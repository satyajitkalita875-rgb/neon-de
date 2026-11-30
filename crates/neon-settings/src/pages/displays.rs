//! Displays settings: async live monitor detection, 4× supersampled macOS-style spatial
//! monitor preview, real Display Brightness via systemd-logind, Refresh Rate selector,
//! fractional scaling, rotation, primary display selection, and 15-second safe revert countdown.

use std::{f64::consts::PI, rc::Rc};

use gtk4::{
    Align, Box as GtkBox, Button, DrawingArea, DropDown, Orientation, Scale, ScrolledWindow,
    Spinner, StringList, Switch,
    cairo::{self, Format, ImageSurface, LinearGradient, RadialGradient},
    prelude::*,
};
use neon_ipc::{IpcRequest, OutputInfo};
use neon_system::power;

use crate::{
    state::{SettingsController, fetch_outputs_sync},
    ui::{
        append_rows, boxed_card, display_confirm_countdown_dialog, info_row, page_shell, run_async,
        section_heading, setting_row, status_badge,
    },
};

struct DisplaysData {
    outputs: Vec<OutputInfo>,
    brightness: Option<u32>,
}

pub fn build_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();

    let root = GtkBox::new(Orientation::Vertical, 2);
    page.append(&root);

    let load_card = boxed_card();
    let spin = Spinner::new();
    spin.start();
    load_card.append(&setting_row("Detecting Displays…", "", &spin));
    root.append(&load_card);

    let socket = ctrl.ipc_socket.clone();
    let ctrl_done = Rc::clone(&ctrl);
    let root_done = root.clone();
    run_async(
        move || DisplaysData {
            outputs: fetch_outputs_sync(&socket),
            brightness: power::read_backlight_percent(),
        },
        move |data| render_displays(&root_done, ctrl_done, data),
    );

    scroller
}

fn is_builtin_display(raw: &str) -> bool {
    let low = raw.to_ascii_lowercase();
    low.starts_with("embeddeddisplayport")
        || low.starts_with("edp")
        || low.starts_with("lvds")
        || low.starts_with("dsi")
}

fn friendly_display_name(raw: &str) -> String {
    let low = raw.to_ascii_lowercase();
    let suffix_num = raw
        .rsplit('-')
        .next()
        .and_then(|s| s.parse::<u32>().ok());

    if is_builtin_display(raw) {
        return "Built-in Display".to_string();
    }
    if low.starts_with("hdmi") {
        return match suffix_num {
            Some(n) if n > 1 => format!("HDMI Display {n}"),
            _ => "HDMI Display".to_string(),
        };
    }
    if low.starts_with("displayport") || low.starts_with("dp-") || low == "dp" {
        return match suffix_num {
            Some(n) if n > 1 => format!("DisplayPort {n}"),
            _ => "DisplayPort".to_string(),
        };
    }
    if low.starts_with("dvi") {
        return match suffix_num {
            Some(n) if n > 1 => format!("DVI Display {n}"),
            _ => "DVI Display".to_string(),
        };
    }
    if low.starts_with("vga") {
        return match suffix_num {
            Some(n) if n > 1 => format!("VGA Display {n}"),
            _ => "VGA Display".to_string(),
        };
    }
    if low.starts_with("neon-") || low.starts_with("winit") || low.starts_with("virtual") {
        return "NEON Display".to_string();
    }
    raw.to_string()
}

fn format_refresh_hz(refresh_mhz: i32) -> String {
    let hz = f64::from(refresh_mhz.max(1_000)) / 1000.0;
    if (hz - hz.round()).abs() < 0.15 {
        format!("{:.0} Hz", hz.round())
    } else {
        format!("{hz:.2} Hz")
    }
}

fn collect_refresh_rates_mhz(out: &OutputInfo) -> Vec<i32> {
    let mut rates: Vec<i32> = out
        .available_refresh_rates_mhz
        .iter()
        .copied()
        .filter(|&r| r >= 20_000)
        .collect();
    let current = if out.refresh_mhz >= 20_000 {
        out.refresh_mhz
    } else {
        60_000
    };
    if !rates.iter().any(|&r| (r - current).abs() <= 50) {
        rates.push(current);
    }
    rates.sort_unstable_by(|a, b| b.cmp(a));
    let mut deduped: Vec<i32> = Vec::with_capacity(rates.len());
    for r in rates {
        if !deduped.iter().any(|&existing| (existing - r).abs() <= 50) {
            deduped.push(r);
        }
    }
    deduped
}

fn render_displays(root: &GtkBox, ctrl: Rc<SettingsController>, data: DisplaysData) {
    while let Some(child) = root.first_child() {
        root.remove(&child);
    }

    // ── Arrangement Preview ──────────────────────────────────────────────────
    root.append(&section_heading("Displays"));
    let layout_card = boxed_card();

    let refresh_btn = Button::with_label("Detect Displays");
    refresh_btn.add_css_class("settings-secondary-btn");
    {
        let ctrl_c = Rc::clone(&ctrl);
        refresh_btn.connect_clicked(move |_| {
            ctrl_c.rebuild_page("displays");
            ctrl_c.set_status_info("Refreshed displays");
        });
    }

    if data.outputs.is_empty() {
        layout_card.append(&setting_row("No Active Displays", "", &refresh_btn));
    } else {
        let canvas = build_arrangement_canvas(data.outputs.clone());
        canvas.set_margin_top(10);
        canvas.set_margin_bottom(6);
        canvas.set_margin_start(12);
        canvas.set_margin_end(12);
        layout_card.append(&canvas);
        layout_card.append(&setting_row(
            &format!(
                "{} Connected Display{}",
                data.outputs.len(),
                if data.outputs.len() == 1 { "" } else { "s" }
            ),
            "",
            &refresh_btn,
        ));
    }
    root.append(&layout_card);

    // ── Display Brightness (Real logind backlight control) ───────────────────
    if let Some(pct) = data.brightness {
        root.append(&section_heading("Brightness"));
        let br_card = boxed_card();
        let scale = Scale::with_range(Orientation::Horizontal, 5.0, 100.0, 1.0);
        scale.add_css_class("settings-scale");
        scale.set_width_request(156);
        scale.set_draw_value(true);
        scale.set_digits(0);
        scale.set_value(f64::from(pct.clamp(5, 100)));
        scale.connect_value_changed(|s| {
            let v = s.value().round() as u32;
            std::thread::spawn(move || {
                let _ = power::set_backlight_percent(v);
            });
        });
        br_card.append(&setting_row("Display Brightness", "", &scale));
        root.append(&br_card);
    }

    // ── Per-Monitor Configuration ────────────────────────────────────────────
    if !data.outputs.is_empty() {
        root.append(&section_heading("Monitors"));
    }

    for out in &data.outputs {
        let card = boxed_card();
        let display_title = friendly_display_name(&out.name);
        let header_badge = if out.primary {
            status_badge("Primary", "ok")
        } else {
            status_badge("Secondary", "")
        };

        let rates_mhz = collect_refresh_rates_mhz(out);
        let rate_labels: Vec<String> = rates_mhz.iter().map(|&r| format_refresh_hz(r)).collect();
        let rate_strs: Vec<&str> = rate_labels.iter().map(String::as_str).collect();
        let rate_dd = DropDown::new(Some(StringList::new(&rate_strs)), gtk4::Expression::NONE);
        rate_dd.set_valign(Align::Center);
        let init_rate_idx = rates_mhz
            .iter()
            .enumerate()
            .min_by_key(|(_, r)| (**r - out.refresh_mhz).abs())
            .map(|(i, _)| i as u32)
            .unwrap_or(0);
        rate_dd.set_selected(init_rate_idx);

        let scale_values = [1.0_f64, 1.25, 1.5, 1.75, 2.0];
        let scale_dd = DropDown::new(
            Some(StringList::new(&["100%", "125%", "150%", "175%", "200%"])),
            gtk4::Expression::NONE,
        );
        scale_dd.set_valign(Align::Center);
        let init_scale_idx = scale_values
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (*a - out.scale)
                    .abs()
                    .partial_cmp(&(*b - out.scale).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i as u32)
            .unwrap_or(0);
        scale_dd.set_selected(init_scale_idx);

        let transforms = ["normal", "90", "180", "270"];
        let rot_dd = DropDown::new(
            Some(StringList::new(&[
                "Standard (0°)",
                "90°",
                "180°",
                "270°",
            ])),
            gtk4::Expression::NONE,
        );
        rot_dd.set_valign(Align::Center);
        rot_dd.set_selected(match out.transform.as_str() {
            "90" => 1,
            "180" => 2,
            "270" => 3,
            _ => 0,
        });

        let primary_sw = Switch::new();
        primary_sw.set_active(out.primary);
        primary_sw.set_valign(Align::Center);

        let apply_btn = Button::with_label("Apply Changes");
        apply_btn.add_css_class("settings-action-btn");
        {
            let ctrl_c = Rc::clone(&ctrl);
            let prev = out.clone();
            let display_title_c = display_title.clone();
            let rates_c = rates_mhz.clone();
            let rate_dd_c = rate_dd.clone();
            let scale_dd_c = scale_dd.clone();
            let rot_dd_c = rot_dd.clone();
            let primary_sw_c = primary_sw.clone();

            apply_btn.connect_clicked(move |_| {
                let new_refresh = rates_c
                    .get(rate_dd_c.selected() as usize)
                    .copied()
                    .unwrap_or(prev.refresh_mhz);
                let refresh_changed = (new_refresh - prev.refresh_mhz).abs() > 50;
                let new_scale = scale_values
                    .get(scale_dd_c.selected() as usize)
                    .copied()
                    .unwrap_or(1.0);
                let new_transform = transforms
                    .get(rot_dd_c.selected() as usize)
                    .copied()
                    .unwrap_or("normal")
                    .to_string();
                let new_primary = primary_sw_c.is_active();

                let apply_req = IpcRequest::ConfigureOutput {
                    name: prev.name.clone(),
                    x: Some(prev.x),
                    y: Some(prev.y),
                    scale: Some(new_scale),
                    primary: Some(new_primary),
                    transform: Some(new_transform),
                    refresh_mhz: refresh_changed.then_some(new_refresh),
                };

                match ctrl_c.send_ipc(apply_req) {
                    Ok(_) => {
                        let ctrl_keep = Rc::clone(&ctrl_c);
                        let ctrl_rev = Rc::clone(&ctrl_c);
                        let prev_for_revert = prev.clone();
                        let title_keep = display_title_c.clone();
                        display_confirm_countdown_dialog(
                            &ctrl_c.window,
                            15,
                            move || {
                                ctrl_keep.set_status_ok(&format!("Saved {title_keep}"));
                                ctrl_keep.rebuild_page("displays");
                            },
                            move || {
                                let revert_req = IpcRequest::ConfigureOutput {
                                    name: prev_for_revert.name.clone(),
                                    x: Some(prev_for_revert.x),
                                    y: Some(prev_for_revert.y),
                                    scale: Some(prev_for_revert.scale),
                                    primary: Some(prev_for_revert.primary),
                                    transform: Some(prev_for_revert.transform.clone()),
                                    refresh_mhz: refresh_changed
                                        .then_some(prev_for_revert.refresh_mhz),
                                };
                                let _ = ctrl_rev.send_ipc(revert_req);
                                ctrl_rev.set_status_info("Reverted display settings");
                                ctrl_rev.rebuild_page("displays");
                            },
                        );
                    }
                    Err(err) => {
                        ctrl_c.set_status_err(&format!("Display update failed: {err}"));
                    }
                }
            });
        }

        append_rows(
            &card,
            vec![
                setting_row(&display_title, "", &header_badge),
                info_row(
                    "Resolution",
                    "",
                    &format!("{} × {}", out.width, out.height),
                ),
                setting_row("Refresh Rate", "", &rate_dd),
                setting_row("Display Scaling", "", &scale_dd),
                setting_row("Rotation", "", &rot_dd),
                setting_row("Primary Display", "", &primary_sw),
                setting_row("Apply Changes", "", &apply_btn),
            ],
        );
        root.append(&card);
    }
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, PI * 1.5);
    cr.close_path();
}

/// Renders a 4× supersampled anti-aliased surface and downsamples it via 4×4 box filtering
/// so monitor bezels, rounded corners, stands, and wallpaper gradients are razor-smooth.
fn render_supersampled_monitors(
    width: i32,
    height: i32,
    monitors: &[(f64, f64, f64, f64, bool, bool)],
) -> Option<ImageSurface> {
    if width <= 0 || height <= 0 {
        return None;
    }
    const SS: i32 = 4;
    let sw = width * SS;
    let sh = height * SS;
    let mut hi = ImageSurface::create(Format::ARgb32, sw, sh).ok()?;
    {
        let cr = cairo::Context::new(&hi).ok()?;
        cr.set_antialias(cairo::Antialias::Best);
        cr.scale(f64::from(SS), f64::from(SS));

        for &(rx, ry, rw, rh, is_primary, is_builtin) in monitors {
            let bezel_r = (rh * 0.085).clamp(6.0, 9.5);
            let pad = (rh * 0.045).clamp(3.2, 4.5);

            // Soft ambient drop shadow beneath the display
            for step in 0..4 {
                let spread = 1.5 + f64::from(step) * 2.2;
                let alpha = 0.14 - f64::from(step) * 0.03;
                rounded_rect(
                    &cr,
                    rx - spread * 0.35,
                    ry + 2.5 + spread * 0.45,
                    rw + spread * 0.70,
                    rh + spread * 0.60,
                    bezel_r + spread * 0.4,
                );
                cr.set_source_rgba(0.0, 0.0, 0.0, alpha.max(0.01));
                let _ = cr.fill();
            }

            // Hardware silhouette base: MacBook sleek lip (built-in) or Studio Display stand (external)
            if is_builtin {
                let base_w = rw * 1.14;
                let base_h = 5.0;
                let base_x = rx + (rw - base_w) * 0.5;
                let base_y = ry + rh - 0.5;
                let base_grad = LinearGradient::new(base_x, base_y, base_x, base_y + base_h);
                base_grad.add_color_stop_rgba(0.0, 0.56, 0.60, 0.68, 0.92);
                base_grad.add_color_stop_rgba(0.55, 0.36, 0.40, 0.47, 0.94);
                base_grad.add_color_stop_rgba(1.0, 0.20, 0.23, 0.29, 0.90);
                rounded_rect(&cr, base_x, base_y, base_w, base_h, 2.5);
                let _ = cr.set_source(&base_grad);
                let _ = cr.fill();

                // Center thumb-notch accent on laptop base
                let notch_w = (rw * 0.14).clamp(16.0, 26.0);
                rounded_rect(
                    &cr,
                    rx + (rw - notch_w) * 0.5,
                    base_y,
                    notch_w,
                    1.8,
                    0.9,
                );
                cr.set_source_rgba(0.10, 0.12, 0.16, 0.55);
                let _ = cr.fill();
            } else {
                // External Studio Display neck + slim aluminum foot
                let neck_w = (rw * 0.13).clamp(14.0, 22.0);
                let neck_h = 10.5;
                let neck_x = rx + (rw - neck_w) * 0.5;
                let neck_y = ry + rh - 1.0;
                let neck_grad = LinearGradient::new(neck_x, neck_y, neck_x + neck_w, neck_y);
                neck_grad.add_color_stop_rgba(0.0, 0.42, 0.46, 0.54, 0.92);
                neck_grad.add_color_stop_rgba(0.5, 0.62, 0.66, 0.74, 0.95);
                neck_grad.add_color_stop_rgba(1.0, 0.38, 0.42, 0.49, 0.92);
                cr.rectangle(neck_x, neck_y, neck_w, neck_h);
                let _ = cr.set_source(&neck_grad);
                let _ = cr.fill();

                let foot_w = (rw * 0.36).clamp(38.0, 62.0);
                let foot_h = 3.6;
                let foot_x = rx + (rw - foot_w) * 0.5;
                let foot_y = neck_y + neck_h - 1.2;
                rounded_rect(&cr, foot_x, foot_y, foot_w, foot_h, 1.8);
                cr.set_source_rgba(0.54, 0.58, 0.66, 0.92);
                let _ = cr.fill();
            }

            // Outer dark anodized bezel
            rounded_rect(&cr, rx, ry, rw, rh, bezel_r);
            let bezel_grad = LinearGradient::new(rx, ry, rx, ry + rh);
            bezel_grad.add_color_stop_rgba(0.0, 0.16, 0.18, 0.22, 0.98);
            bezel_grad.add_color_stop_rgba(1.0, 0.08, 0.09, 0.12, 0.99);
            let _ = cr.set_source(&bezel_grad);
            let _ = cr.fill();

            // Inner screen area with smooth macOS Sequoia-inspired wallpaper gradient
            let sx = rx + pad;
            let sy = ry + pad;
            let sw_in = (rw - pad * 2.0).max(20.0);
            let sh_in = (rh - pad * 2.0).max(16.0);
            let inner_r = (bezel_r - pad * 0.65).max(3.5);

            cr.save().ok();
            rounded_rect(&cr, sx, sy, sw_in, sh_in, inner_r);
            cr.clip();

            let screen_grad = LinearGradient::new(sx, sy, sx + sw_in, sy + sh_in);
            if is_primary {
                screen_grad.add_color_stop_rgba(0.0, 0.07, 0.26, 0.62, 1.0);
                screen_grad.add_color_stop_rgba(0.45, 0.11, 0.42, 0.78, 1.0);
                screen_grad.add_color_stop_rgba(0.82, 0.22, 0.30, 0.70, 1.0);
                screen_grad.add_color_stop_rgba(1.0, 0.08, 0.16, 0.36, 1.0);
            } else {
                screen_grad.add_color_stop_rgba(0.0, 0.14, 0.19, 0.32, 1.0);
                screen_grad.add_color_stop_rgba(0.55, 0.20, 0.26, 0.40, 1.0);
                screen_grad.add_color_stop_rgba(1.0, 0.10, 0.14, 0.24, 1.0);
            }
            cr.rectangle(sx, sy, sw_in, sh_in);
            let _ = cr.set_source(&screen_grad);
            let _ = cr.fill();

            // Soft aurora highlight bloom inside screen
            let glow = RadialGradient::new(
                sx + sw_in * 0.26,
                sy + sh_in * 0.22,
                2.0,
                sx + sw_in * 0.26,
                sy + sh_in * 0.22,
                sw_in * 0.72,
            );
            if is_primary {
                glow.add_color_stop_rgba(0.0, 0.34, 0.78, 1.0, 0.42);
                glow.add_color_stop_rgba(0.55, 0.20, 0.56, 0.96, 0.14);
                glow.add_color_stop_rgba(1.0, 0.10, 0.20, 0.50, 0.0);
            } else {
                glow.add_color_stop_rgba(0.0, 0.62, 0.70, 0.88, 0.24);
                glow.add_color_stop_rgba(1.0, 0.20, 0.24, 0.36, 0.0);
            }
            cr.rectangle(sx, sy, sw_in, sh_in);
            let _ = cr.set_source(&glow);
            let _ = cr.fill();

            // Subtle macOS top menu bar strip inside preview
            let bar_h = (sh_in * 0.085).clamp(4.5, 6.5);
            cr.set_source_rgba(0.04, 0.06, 0.12, 0.34);
            cr.rectangle(sx, sy, sw_in, bar_h);
            let _ = cr.fill();

            // Subtle bottom translucent floating dock capsule inside preview
            let dock_w = (sw_in * 0.36).clamp(24.0, 56.0);
            let dock_h = (sh_in * 0.085).clamp(4.5, 6.5);
            let dock_x = sx + (sw_in - dock_w) * 0.5;
            let dock_y = sy + sh_in - dock_h - 3.5;
            rounded_rect(&cr, dock_x, dock_y, dock_w, dock_h, dock_h * 0.5);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.24);
            let _ = cr.fill();

            cr.restore().ok();

            // Crisp specular rim highlight around outer bezel
            rounded_rect(&cr, rx + 0.5, ry + 0.5, rw - 1.0, rh - 1.0, bezel_r - 0.4);
            if is_primary {
                cr.set_source_rgba(0.58, 0.80, 1.0, 0.52);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.26);
            }
            cr.set_line_width(1.0);
            let _ = cr.stroke();
        }
    }

    hi.flush();
    let src_stride = hi.stride() as usize;
    let src_data = hi.data().ok()?;
    let mut dst = ImageSurface::create(Format::ARgb32, width, height).ok()?;
    let dst_stride = dst.stride() as usize;
    {
        let mut dst_data = dst.data().ok()?;
        let ss = SS as usize;
        for y in 0..(height as usize) {
            for x in 0..(width as usize) {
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

fn build_arrangement_canvas(outputs: Vec<OutputInfo>) -> DrawingArea {
    let area = DrawingArea::new();
    area.add_css_class("monitor-canvas");
    area.set_content_height(136);
    area.set_hexpand(true);

    area.set_draw_func(move |_, cr, width, height| {
        if width <= 0 || height <= 0 {
            return;
        }
        let w = f64::from(width);
        let h = f64::from(height);

        let min_x = outputs.iter().map(|o| o.x).min().unwrap_or(0) as f64;
        let min_y = outputs.iter().map(|o| o.y).min().unwrap_or(0) as f64;
        let max_x = outputs
            .iter()
            .map(|o| o.x + o.width.max(320))
            .max()
            .unwrap_or(1920) as f64;
        let max_y = outputs
            .iter()
            .map(|o| o.y + o.height.max(200))
            .max()
            .unwrap_or(1080) as f64;

        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        let pad_x = 22.0;
        let pad_top = 12.0;
        let pad_bottom = 22.0;
        let scale = ((w - pad_x * 2.0) / span_x)
            .min((h - pad_top - pad_bottom) / span_y)
            .min(0.105);
        let offset_x = (w - span_x * scale) * 0.5;
        let offset_y = pad_top + ((h - pad_top - pad_bottom) - span_y * scale) * 0.5;

        let mut rects: Vec<(f64, f64, f64, f64, bool, bool)> = Vec::with_capacity(outputs.len());
        for out in &outputs {
            let rx = offset_x + (out.x as f64 - min_x) * scale;
            let ry = offset_y + (out.y as f64 - min_y) * scale;
            let rw = (out.width as f64 * scale).max(76.0);
            let rh = (out.height as f64 * scale).max(48.0);
            rects.push((rx, ry, rw, rh, out.primary, is_builtin_display(&out.name)));
        }

        // 1. Blit 4× supersampled anti-aliased monitor hardware & wallpaper surfaces.
        if let Some(surf) = render_supersampled_monitors(width, height, &rects) {
            let _ = cr.set_source_surface(&surf, 0.0, 0.0);
            let _ = cr.paint();
        }

        // 2. Render razor-sharp subpixel-hinted centered labels directly on top.
        cr.set_antialias(cairo::Antialias::Best);
        if let Ok(mut fo) = cairo::FontOptions::new() {
            fo.set_antialias(cairo::Antialias::Subpixel);
            fo.set_subpixel_order(cairo::SubpixelOrder::Rgb);
            fo.set_hint_style(cairo::HintStyle::Slight);
            fo.set_hint_metrics(cairo::HintMetrics::Off);
            cr.set_font_options(&fo);
        }

        for (out, &(rx, ry, rw, rh, _, _)) in outputs.iter().zip(rects.iter()) {
            let title = friendly_display_name(&out.name);
            let sub = format!(
                "{} × {} · {}",
                out.width,
                out.height,
                format_refresh_hz(out.refresh_mhz)
            );
            let cx = rx + rw * 0.5;
            let cy = ry + rh * 0.5;

            cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
            cr.set_font_size(11.5);
            if let Ok(ext) = cr.text_extents(&title) {
                let tx = cx - (ext.width() * 0.5 + ext.x_bearing());
                let ty = cy - 2.0;
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
                cr.move_to(tx, ty + 1.0);
                let _ = cr.show_text(&title);
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
                cr.move_to(tx, ty);
                let _ = cr.show_text(&title);
            }

            cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
            cr.set_font_size(9.5);
            if let Ok(ext) = cr.text_extents(&sub) {
                let tx = cx - (ext.width() * 0.5 + ext.x_bearing());
                let ty = cy + 12.5;
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.30);
                cr.move_to(tx, ty + 1.0);
                let _ = cr.show_text(&sub);
                cr.set_source_rgba(0.90, 0.94, 1.0, 0.86);
                cr.move_to(tx, ty);
                let _ = cr.show_text(&sub);
            }
        }
    });

    area
}
