//! 4× Supersampled Anti-Aliased Vector Icon Engine for NEON DE Quick Settings.
//!
//! Renders crisp, pure-geometry Lucide / Apple–style Cairo vector glyphs at 4× supersampling
//! (above the HiDPI scale factor) downsampled via exact 4×4 box filtering.
//!
//! Every `QsVectorIcon` reads GTK4's live resolved CSS `color` (`widget.color()`), reacting
//! seamlessly to Dark Mode, Light Mode, High Contrast, `.active`, `.muted`, and `:hover`,
//! while caching the downsampled `ImageSurface` per `(kind, size, scale, rgba)` for O(1) repaints.

use std::{
    cell::{Cell, RefCell},
    f64::consts::PI,
    rc::Rc,
};

use gtk4::{
    Align, DrawingArea,
    cairo::{self, Format, ImageSurface, LineCap, LineJoin},
    prelude::*,
};

/// All vector icon glyphs used across Quick Settings and its in-place sub-menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QsIconKind {
    Battery { pct: u8, charging: bool },
    Power,
    Wifi { strength: u8 },
    Bluetooth,
    ChevronRight,
    ChevronLeft,
    ChevronDown,
    SunHigh,
    SpeakerLow,
    SpeakerHigh,
    SpeakerMuted,
    SpeakerSmall,
    Mic,
    MicMuted,
    MicSmall,
    Tiling,
    LayoutDwindle,
    LayoutMaster,
    Moon,
    Screenshot,
    Refresh,
    Lock,
    Check,
    BtHeadphones,
    BtSpeaker,
    BtMouse,
    BtKeyboard,
    BtGamepad,
    BtPhone,
    Bell,
    BellOff,
    Close,
    AlertTriangle,
    Trash,
}

impl QsIconKind {
    /// Maps a BlueZ `Icon` hint string to a crisp supersampled Bluetooth device glyph.
    pub fn from_bt_hint(icon: Option<&str>) -> Self {
        match icon.unwrap_or("") {
            "audio-headphones" | "audio-headset" => Self::BtHeadphones,
            "audio-card" | "audio-speakers" => Self::BtSpeaker,
            "input-mouse" => Self::BtMouse,
            "input-keyboard" => Self::BtKeyboard,
            "input-gaming" => Self::BtGamepad,
            "phone" => Self::BtPhone,
            _ => Self::Bluetooth,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    kind: QsIconKind,
    w: i32,
    h: i32,
    scale: i32,
    rgba_packed: u32,
}

/// Theme-reactive, HiDPI-aware, 4× supersampled anti-aliased vector icon widget.
#[derive(Clone)]
pub struct QsVectorIcon {
    area: DrawingArea,
    kind: Rc<Cell<QsIconKind>>,
}

impl QsVectorIcon {
    /// Creates a square `size × size` logical-px crisp flat Lucide vector icon.
    pub fn new(kind: QsIconKind, size: i32) -> Self {
        Self::new_sized(kind, size, size)
    }

    /// Creates a `width × height` logical-px crisp flat Lucide vector icon.
    pub fn new_sized(kind: QsIconKind, width: i32, height: i32) -> Self {
        let area = DrawingArea::new();
        area.set_content_width(width);
        area.set_content_height(height);
        area.set_size_request(width, height);
        area.set_hexpand(false);
        area.set_vexpand(false);
        area.set_halign(Align::Center);
        area.set_valign(Align::Center);
        area.set_can_target(false);

        let kind_cell = Rc::new(Cell::new(kind));
        let cache: Rc<RefCell<Option<(CacheKey, ImageSurface)>>> = Rc::new(RefCell::new(None));

        {
            let kind_c = Rc::clone(&kind_cell);
            let cache_c = Rc::clone(&cache);
            area.set_draw_func(move |widget, cr, w, h| {
                if w <= 0 || h <= 0 {
                    return;
                }
                let scale = widget.scale_factor().clamp(1, 4);
                let col = widget.color();
                let r = f64::from(col.red());
                let g = f64::from(col.green());
                let b = f64::from(col.blue());
                let a = f64::from(col.alpha());
                let key = CacheKey {
                    kind: kind_c.get(),
                    w,
                    h,
                    scale,
                    rgba_packed: pack_rgba(r, g, b, a),
                };

                let mut guard = cache_c.borrow_mut();
                let needs_render = guard.as_ref().is_none_or(|(k, _)| *k != key);
                if needs_render {
                    if let Some(surf) = render_supersampled_icon(key.kind, w, h, scale, (r, g, b, a))
                    {
                        *guard = Some((key, surf));
                    } else {
                        *guard = None;
                    }
                }

                if let Some((_, ref surf)) = *guard {
                    let _ = cr.save();
                    let inv = 1.0 / f64::from(scale);
                    cr.scale(inv, inv);
                    let _ = cr.set_source_surface(surf, 0.0, 0.0);
                    let _ = cr.paint();
                    let _ = cr.restore();
                }
            });
        }

        Self {
            area,
            kind: kind_cell,
        }
    }

    pub fn widget(&self) -> &DrawingArea {
        &self.area
    }

    /// Updates the displayed vector glyph and schedules a crisp redraw if changed.
    pub fn set_kind(&self, kind: QsIconKind) {
        if self.kind.get() != kind {
            self.kind.set(kind);
            self.area.queue_draw();
        }
    }

    pub fn add_css_class(&self, cls: &str) {
        self.area.add_css_class(cls);
    }

    pub fn remove_css_class(&self, cls: &str) {
        self.area.remove_css_class(cls);
    }
}

fn pack_rgba(r: f64, g: f64, b: f64, a: f64) -> u32 {
    let rb = (r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let gb = (g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let bb = (b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let ab = (a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (rb << 24) | (gb << 16) | (bb << 8) | ab
}

/// Renders any [`QsIconKind`] at 4× supersampling above the target physical resolution and
/// downsamples via exact 4×4 box filtering into an `ARgb32` `ImageSurface`.
pub fn render_supersampled_icon(
    kind: QsIconKind,
    logical_w: i32,
    logical_h: i32,
    scale_factor: i32,
    rgba: (f64, f64, f64, f64),
) -> Option<ImageSurface> {
    let pw = (logical_w * scale_factor).max(1);
    let ph = (logical_h * scale_factor).max(1);
    const SS: i32 = 4;
    let sw = pw * SS;
    let sh = ph * SS;

    let mut hi = ImageSurface::create(Format::ARgb32, sw, sh).ok()?;
    {
        let cr = cairo::Context::new(&hi).ok()?;
        cr.set_antialias(cairo::Antialias::Best);
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);

        if matches!(kind, QsIconKind::Battery { .. }) {
            let sx = f64::from(sw) / 24.0;
            let sy = f64::from(sh) / 14.0;
            let s = sx.min(sy);
            let ox = (f64::from(sw) - 24.0 * s) * 0.5;
            let oy = (f64::from(sh) - 14.0 * s) * 0.5;
            cr.translate(ox, oy);
            cr.scale(s, s);
        } else {
            let s = (f64::from(sw).min(f64::from(sh))) / 24.0;
            let ox = (f64::from(sw) - 24.0 * s) * 0.5;
            let oy = (f64::from(sh) - 24.0 * s) * 0.5;
            cr.translate(ox, oy);
            cr.scale(s, s);
        }

        draw_glyph(&cr, kind, rgba);
    }

    hi.flush();
    let src_stride = hi.stride() as usize;
    let src_data = hi.data().ok()?;
    let mut dst = ImageSurface::create(Format::ARgb32, pw, ph).ok()?;
    let dst_stride = dst.stride() as usize;
    {
        let mut dst_data = dst.data().ok()?;
        let ss = SS as usize;
        for y in 0..(ph as usize) {
            for x in 0..(pw as usize) {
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

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, PI * 1.5);
    cr.close_path();
}

/// Pure, crisp, flat Lucide / Apple vector glyphs.
fn draw_glyph(cr: &cairo::Context, kind: QsIconKind, (r, g, b, a): (f64, f64, f64, f64)) {
    cr.set_source_rgba(r, g, b, a);
    match kind {
        QsIconKind::Battery { pct, charging } => {
            rounded_rect(cr, 1.0, 1.5, 19.2, 11.0, 3.2);
            cr.set_source_rgba(r, g, b, a * 0.95);
            cr.set_line_width(1.55);
            let _ = cr.stroke();

            rounded_rect(cr, 21.3, 4.9, 1.7, 4.2, 0.85);
            cr.set_source_rgba(r, g, b, a * 0.95);
            let _ = cr.fill();

            let frac = f64::from(pct.min(100)) / 100.0;
            let fill_w = (15.0 * frac).max(if pct > 0 { 2.0 } else { 0.0 });
            if fill_w > 0.1 {
                let (fr, fg, fb) = if charging || pct > 20 {
                    (0.204, 0.827, 0.600) // #34d399
                } else if pct > 15 {
                    (0.984, 0.749, 0.141) // #fbbf24
                } else {
                    (0.973, 0.443, 0.443) // #f87171
                };
                let _ = cr.save();
                rounded_rect(cr, 2.3, 2.8, 16.6, 8.4, 2.0);
                cr.clip();
                rounded_rect(cr, 2.5, 3.0, fill_w + 1.2, 8.0, 2.0);
                cr.set_source_rgba(fr, fg, fb, a * 0.34);
                let _ = cr.fill();
                let _ = cr.restore();

                rounded_rect(cr, 3.1, 3.6, fill_w, 6.8, 1.5);
                cr.set_source_rgba(fr, fg, fb, a);
                let _ = cr.fill();
            }

            if charging {
                cr.new_path();
                cr.move_to(11.6, 2.8);
                cr.line_to(8.2, 7.6);
                cr.line_to(10.8, 7.6);
                cr.line_to(9.7, 11.4);
                cr.line_to(13.5, 6.4);
                cr.line_to(10.9, 6.4);
                cr.close_path();
                cr.set_source_rgba(1.0, 1.0, 1.0, a);
                let _ = cr.fill();
            }
        }
        QsIconKind::Power => {
            cr.set_line_width(2.25);
            let start = -45.0_f64.to_radians();
            let end = 225.0_f64.to_radians();
            cr.new_path();
            cr.arc(12.0, 13.0, 8.4, start, end);
            let _ = cr.stroke();

            cr.new_path();
            cr.move_to(12.0, 2.5);
            cr.line_to(12.0, 12.0);
            let _ = cr.stroke();
        }
        QsIconKind::Wifi { strength } => {
            let cx = 12.0;
            let cy = 19.6;
            let a0 = -134.5_f64.to_radians();
            let a1 = -45.5_f64.to_radians();

            cr.set_line_width(2.3);

            cr.set_source_rgba(r, g, b, a * if strength >= 75 { 1.0 } else { 0.30 });
            cr.new_path();
            cr.arc(cx, cy, 14.2, a0, a1);
            let _ = cr.stroke();

            cr.set_source_rgba(r, g, b, a * if strength >= 50 { 1.0 } else { 0.30 });
            cr.new_path();
            cr.arc(cx, cy, 9.6, a0, a1);
            let _ = cr.stroke();

            cr.set_source_rgba(r, g, b, a * if strength >= 25 { 1.0 } else { 0.30 });
            cr.new_path();
            cr.arc(cx, cy, 5.0, a0, a1);
            let _ = cr.stroke();

            cr.set_source_rgba(r, g, b, a);
            cr.new_path();
            cr.arc(cx, cy, 1.45, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
        QsIconKind::Bluetooth => {
            cr.set_line_width(2.3);
            cr.new_path();
            cr.move_to(6.8, 6.8);
            cr.line_to(17.2, 17.2);
            cr.line_to(12.0, 22.2);
            cr.line_to(12.0, 1.8);
            cr.line_to(17.2, 6.8);
            cr.line_to(6.8, 17.2);
            let _ = cr.stroke();
        }
        QsIconKind::ChevronRight => {
            cr.set_line_width(2.4);
            cr.new_path();
            cr.move_to(9.0, 6.0);
            cr.line_to(15.0, 12.0);
            cr.line_to(9.0, 18.0);
            let _ = cr.stroke();
        }
        QsIconKind::ChevronLeft => {
            cr.set_line_width(2.4);
            cr.new_path();
            cr.move_to(15.0, 6.0);
            cr.line_to(9.0, 12.0);
            cr.line_to(15.0, 18.0);
            let _ = cr.stroke();
        }
        QsIconKind::ChevronDown => {
            cr.set_line_width(2.5);
            cr.new_path();
            cr.move_to(6.0, 9.0);
            cr.line_to(12.0, 15.0);
            cr.line_to(18.0, 9.0);
            let _ = cr.stroke();
        }
        QsIconKind::SunHigh => {
            cr.set_line_width(2.2);
            cr.new_path();
            cr.arc(12.0, 12.0, 4.2, 0.0, 2.0 * PI);
            let _ = cr.stroke();
            for i in 0..8 {
                let ang = f64::from(i) * (PI / 4.0);
                cr.new_path();
                cr.move_to(12.0 + ang.cos() * 7.5, 12.0 + ang.sin() * 7.5);
                cr.line_to(12.0 + ang.cos() * 10.0, 12.0 + ang.sin() * 10.0);
                let _ = cr.stroke();
            }
        }
        QsIconKind::SpeakerLow | QsIconKind::SpeakerSmall => {
            draw_speaker_body(cr);
            cr.set_line_width(2.2);
            cr.new_path();
            cr.arc(12.0, 12.0, 5.0, -45.0_f64.to_radians(), 45.0_f64.to_radians());
            let _ = cr.stroke();
        }
        QsIconKind::SpeakerHigh => {
            draw_speaker_body(cr);
            cr.set_line_width(2.2);
            cr.new_path();
            cr.arc(12.0, 12.0, 5.0, -45.0_f64.to_radians(), 45.0_f64.to_radians());
            let _ = cr.stroke();
            cr.new_path();
            cr.arc(12.0, 12.0, 9.6, -45.0_f64.to_radians(), 45.0_f64.to_radians());
            let _ = cr.stroke();
        }
        QsIconKind::SpeakerMuted => {
            draw_speaker_body(cr);
            cr.set_line_width(2.2);
            cr.new_path();
            cr.move_to(16.0, 9.0);
            cr.line_to(21.6, 15.0);
            cr.move_to(21.6, 9.0);
            cr.line_to(16.0, 15.0);
            let _ = cr.stroke();
        }
        QsIconKind::Mic | QsIconKind::MicSmall => {
            draw_mic_body(cr);
        }
        QsIconKind::MicMuted => {
            cr.set_source_rgba(r, g, b, a * 0.62);
            draw_mic_body(cr);
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.25);
            cr.new_path();
            cr.move_to(3.4, 3.4);
            cr.line_to(20.6, 20.6);
            let _ = cr.stroke();
        }
        QsIconKind::Tiling => {
            cr.set_line_width(2.2);
            for (x, y) in [(3.0, 3.0), (14.0, 3.0), (14.0, 14.0), (3.0, 14.0)] {
                rounded_rect(cr, x, y, 7.0, 7.0, 1.5);
                let _ = cr.stroke();
            }
        }
        QsIconKind::LayoutDwindle => {
            cr.set_line_width(2.3);
            cr.new_path();
            cr.move_to(17.0, 8.0);
            cr.line_to(21.0, 12.0);
            cr.line_to(17.0, 16.0);
            let _ = cr.stroke();

            cr.new_path();
            cr.move_to(7.0, 8.0);
            cr.line_to(3.0, 12.0);
            cr.line_to(7.0, 16.0);
            let _ = cr.stroke();

            cr.new_path();
            cr.move_to(3.0, 12.0);
            cr.line_to(21.0, 12.0);
            let _ = cr.stroke();
        }
        QsIconKind::LayoutMaster => {
            cr.set_line_width(2.2);
            for (x, y, w, h, rad) in [
                (3.0, 3.0, 8.0, 18.0, 1.6),
                (14.0, 3.0, 7.0, 7.5, 1.5),
                (14.0, 13.5, 7.0, 7.5, 1.5),
            ] {
                rounded_rect(cr, x, y, w, h, rad);
                let _ = cr.stroke();
            }
        }
        QsIconKind::Moon => {
            let (x1, y1, r1) = (12.0_f64, 12.0_f64, 9.0_f64);
            let (x2, y2, r2) = (16.84_f64, 7.16_f64, 7.0_f64);
            let dx = x2 - x1;
            let dy = y2 - y1;
            let d = (dx * dx + dy * dy).sqrt();
            let a_dist = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
            let h_dist = (r1 * r1 - a_dist * a_dist).max(0.0).sqrt();
            let mx = x1 + a_dist * dx / d;
            let my = y1 + a_dist * dy / d;
            let ix1 = mx + h_dist * (-dy) / d;
            let iy1 = my + h_dist * dx / d;
            let ix2 = mx - h_dist * (-dy) / d;
            let iy2 = my - h_dist * dx / d;

            let ang1_a = (iy1 - y1).atan2(ix1 - x1);
            let ang1_b = (iy2 - y1).atan2(ix2 - x1);
            let ang2_b = (iy2 - y2).atan2(ix2 - x2);
            let ang2_a = (iy1 - y2).atan2(ix1 - x2);

            cr.new_path();
            cr.arc(x1, y1, r1, ang1_a, ang1_b);
            cr.arc_negative(x2, y2, r2, ang2_b, ang2_a);
            cr.close_path();
            let _ = cr.fill();
        }
        QsIconKind::Screenshot => {
            cr.set_line_width(2.2);
            cr.new_path();
            cr.move_to(4.0, 6.8);
            cr.line_to(7.2, 6.8);
            cr.line_to(9.0, 4.0);
            cr.line_to(15.0, 4.0);
            cr.line_to(16.8, 6.8);
            cr.line_to(20.0, 6.8);
            cr.arc(20.0, 8.8, 2.0, -PI * 0.5, 0.0);
            cr.line_to(22.0, 17.8);
            cr.arc(20.0, 17.8, 2.0, 0.0, PI * 0.5);
            cr.line_to(4.0, 19.8);
            cr.arc(4.0, 17.8, 2.0, PI * 0.5, PI);
            cr.line_to(2.0, 8.8);
            cr.arc(4.0, 8.8, 2.0, PI, PI * 1.5);
            cr.close_path();
            let _ = cr.stroke();

            cr.new_path();
            cr.arc(12.0, 13.0, 3.8, 0.0, 2.0 * PI);
            let _ = cr.stroke();
        }
        QsIconKind::Refresh => {
            // Symmetrical Lucide `rotate-cw` circular arrow centered at (12, 12), radius 7.0.
            // Clockwise 290° sweep from 25° around to 315° (-45°), terminating at (16.95, 7.05)
            // where the crisp 90° arrowhead meets the arc tangent cleanly.
            cr.set_line_width(2.15);
            cr.new_path();
            cr.arc(
                12.0,
                12.0,
                7.0,
                25.0_f64.to_radians(),
                315.0_f64.to_radians(),
            );
            let _ = cr.stroke();

            cr.new_path();
            cr.move_to(16.95, 3.3);
            cr.line_to(16.95, 7.05);
            cr.line_to(13.2, 7.05);
            let _ = cr.stroke();
        }
        QsIconKind::Lock => {
            cr.set_line_width(2.1);
            cr.new_path();
            cr.move_to(7.5, 11.0);
            cr.line_to(7.5, 7.2);
            cr.arc(12.0, 7.2, 4.5, PI, 2.0 * PI);
            cr.line_to(16.5, 11.0);
            let _ = cr.stroke();

            rounded_rect(cr, 3.6, 11.0, 16.8, 10.4, 2.2);
            let _ = cr.stroke();
        }
        QsIconKind::Check => {
            cr.set_line_width(2.5);
            cr.new_path();
            cr.move_to(4.2, 12.2);
            cr.line_to(9.2, 17.2);
            cr.line_to(19.8, 6.6);
            let _ = cr.stroke();
        }
        QsIconKind::BtHeadphones => {
            cr.set_line_width(2.15);
            cr.new_path();
            cr.arc(12.0, 12.8, 8.2, PI, 2.0 * PI);
            let _ = cr.stroke();
            rounded_rect(cr, 3.8, 12.6, 3.8, 6.8, 1.7);
            let _ = cr.stroke();
            rounded_rect(cr, 16.4, 12.6, 3.8, 6.8, 1.7);
            let _ = cr.stroke();
        }
        QsIconKind::BtSpeaker => {
            rounded_rect(cr, 5.2, 3.0, 13.6, 18.0, 2.6);
            cr.set_line_width(2.1);
            let _ = cr.stroke();
            cr.new_path();
            cr.arc(12.0, 7.6, 1.2, 0.0, 2.0 * PI);
            let _ = cr.fill();
            cr.new_path();
            cr.arc(12.0, 14.8, 3.5, 0.0, 2.0 * PI);
            let _ = cr.stroke();
        }
        QsIconKind::BtMouse => {
            rounded_rect(cr, 6.2, 3.0, 11.6, 18.0, 5.8);
            cr.set_line_width(2.1);
            let _ = cr.stroke();
            cr.new_path();
            cr.move_to(12.0, 6.8);
            cr.line_to(12.0, 10.8);
            let _ = cr.stroke();
        }
        QsIconKind::BtKeyboard => {
            rounded_rect(cr, 2.6, 5.8, 18.8, 12.4, 2.4);
            cr.set_line_width(2.1);
            let _ = cr.stroke();
            for row_y in [9.8, 12.4] {
                for col_x in [6.2, 9.2, 12.0, 14.8, 17.8] {
                    cr.new_path();
                    cr.arc(col_x, row_y, 0.85, 0.0, 2.0 * PI);
                    let _ = cr.fill();
                }
            }
            cr.new_path();
            cr.move_to(8.0, 15.2);
            cr.line_to(16.0, 15.2);
            let _ = cr.stroke();
        }
        QsIconKind::BtGamepad => {
            rounded_rect(cr, 2.8, 6.8, 18.4, 10.6, 5.2);
            cr.set_line_width(2.1);
            let _ = cr.stroke();
            cr.new_path();
            cr.move_to(6.8, 12.1);
            cr.line_to(10.2, 12.1);
            cr.move_to(8.5, 10.4);
            cr.line_to(8.5, 13.8);
            let _ = cr.stroke();
            cr.new_path();
            cr.arc(15.4, 11.0, 1.0, 0.0, 2.0 * PI);
            let _ = cr.fill();
            cr.new_path();
            cr.arc(17.4, 13.2, 1.0, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
        QsIconKind::BtPhone => {
            rounded_rect(cr, 6.2, 2.6, 11.6, 18.8, 2.4);
            cr.set_line_width(2.1);
            let _ = cr.stroke();
            cr.new_path();
            cr.move_to(10.0, 18.2);
            cr.line_to(14.0, 18.2);
            let _ = cr.stroke();
        }
        QsIconKind::Bell => {
            draw_bell_body(cr);
        }
        QsIconKind::BellOff => {
            draw_bell_body(cr);
            // Crisp diagonal slash with round caps
            cr.set_line_width(2.2);
            cr.new_path();
            cr.move_to(3.4, 3.4);
            cr.line_to(20.6, 20.6);
            let _ = cr.stroke();
        }
        QsIconKind::Close => {
            cr.set_line_width(2.4);
            cr.new_path();
            cr.move_to(6.2, 6.2);
            cr.line_to(17.8, 17.8);
            cr.move_to(17.8, 6.2);
            cr.line_to(6.2, 17.8);
            let _ = cr.stroke();
        }
        QsIconKind::AlertTriangle => {
            cr.set_line_width(2.15);
            cr.new_path();
            cr.move_to(10.6, 4.0);
            cr.curve_to(11.3, 2.8, 12.7, 2.8, 13.4, 4.0);
            cr.line_to(20.8, 17.4);
            cr.curve_to(21.5, 18.7, 20.6, 20.2, 19.1, 20.2);
            cr.line_to(4.9, 20.2);
            cr.curve_to(3.4, 20.2, 2.5, 18.7, 3.2, 17.4);
            cr.close_path();
            let _ = cr.stroke();

            cr.set_line_width(2.15);
            cr.new_path();
            cr.move_to(12.0, 9.2);
            cr.line_to(12.0, 13.6);
            let _ = cr.stroke();

            cr.new_path();
            cr.arc(12.0, 16.8, 1.15, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
        QsIconKind::Trash => {
            cr.set_line_width(2.05);
            cr.new_path();
            // Top bar + lid handle
            cr.move_to(3.8, 6.5);
            cr.line_to(20.2, 6.5);
            cr.move_to(9.2, 6.5);
            cr.line_to(9.2, 4.4);
            cr.curve_to(9.2, 3.6, 9.8, 3.2, 10.6, 3.2);
            cr.line_to(13.4, 3.2);
            cr.curve_to(14.2, 3.2, 14.8, 3.6, 14.8, 4.4);
            cr.line_to(14.8, 6.5);
            let _ = cr.stroke();

            // Tapered bin body
            cr.new_path();
            cr.move_to(5.8, 6.5);
            cr.line_to(6.8, 19.2);
            cr.curve_to(6.9, 20.2, 7.6, 20.8, 8.6, 20.8);
            cr.line_to(15.4, 20.8);
            cr.curve_to(16.4, 20.8, 17.1, 20.2, 17.2, 19.2);
            cr.line_to(18.2, 6.5);
            let _ = cr.stroke();

            // Two inner vertical slats
            cr.set_line_width(1.85);
            cr.new_path();
            cr.move_to(10.0, 10.6);
            cr.line_to(10.3, 16.8);
            cr.move_to(14.0, 10.6);
            cr.line_to(13.7, 16.8);
            let _ = cr.stroke();
        }
    }
}

fn draw_bell_body(cr: &cairo::Context) {
    cr.set_line_width(2.1);
    cr.new_path();
    // Symmetrical Lucide bell dome + flared rim
    cr.move_to(18.0, 9.2);
    cr.arc_negative(12.0, 9.2, 6.0, 0.0, PI);
    cr.curve_to(6.0, 14.4, 4.6, 16.0, 3.4, 17.0);
    cr.line_to(20.6, 17.0);
    cr.curve_to(19.4, 16.0, 18.0, 14.4, 18.0, 9.2);
    cr.close_path();
    let _ = cr.stroke();

    // Clapper arc at bottom
    cr.new_path();
    cr.arc(12.0, 19.0, 2.2, 0.15 * PI, 0.85 * PI);
    let _ = cr.stroke();
}

fn draw_speaker_body(cr: &cairo::Context) {
    cr.set_line_width(2.2);
    cr.new_path();
    cr.move_to(11.0, 5.0);
    cr.line_to(6.0, 9.0);
    cr.line_to(2.2, 9.0);
    cr.line_to(2.2, 15.0);
    cr.line_to(6.0, 15.0);
    cr.line_to(11.0, 19.0);
    cr.close_path();
    let _ = cr.stroke();
}

fn draw_mic_body(cr: &cairo::Context) {
    cr.set_line_width(2.2);
    rounded_rect(cr, 9.0, 2.0, 6.0, 12.0, 3.0);
    let _ = cr.stroke();

    cr.new_path();
    cr.move_to(18.6, 10.2);
    cr.line_to(18.6, 12.0);
    cr.arc(12.0, 12.0, 6.6, 0.0, PI);
    cr.line_to(5.4, 10.2);
    let _ = cr.stroke();

    cr.new_path();
    cr.move_to(12.0, 18.6);
    cr.line_to(12.0, 22.0);
    cr.move_to(8.2, 22.0);
    cr.line_to(15.8, 22.0);
    let _ = cr.stroke();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_supersampled_qs_icons_with_smooth_anti_aliased_edges() {
        let icons = [
            QsIconKind::Battery {
                pct: 84,
                charging: false,
            },
            QsIconKind::Battery {
                pct: 42,
                charging: true,
            },
            QsIconKind::Power,
            QsIconKind::Wifi { strength: 100 },
            QsIconKind::Wifi { strength: 45 },
            QsIconKind::Bluetooth,
            QsIconKind::ChevronRight,
            QsIconKind::ChevronLeft,
            QsIconKind::ChevronDown,
            QsIconKind::SunHigh,
            QsIconKind::SpeakerLow,
            QsIconKind::SpeakerHigh,
            QsIconKind::SpeakerMuted,
            QsIconKind::SpeakerSmall,
            QsIconKind::Mic,
            QsIconKind::MicMuted,
            QsIconKind::MicSmall,
            QsIconKind::Tiling,
            QsIconKind::LayoutDwindle,
            QsIconKind::LayoutMaster,
            QsIconKind::Moon,
            QsIconKind::Screenshot,
            QsIconKind::Refresh,
            QsIconKind::Lock,
            QsIconKind::Check,
            QsIconKind::BtHeadphones,
            QsIconKind::BtSpeaker,
            QsIconKind::BtMouse,
            QsIconKind::BtKeyboard,
            QsIconKind::BtGamepad,
            QsIconKind::BtPhone,
            QsIconKind::Bell,
            QsIconKind::BellOff,
            QsIconKind::Close,
            QsIconKind::AlertTriangle,
            QsIconKind::Trash,
        ];

        for kind in icons {
            let (w, h) = if matches!(kind, QsIconKind::Battery { .. }) {
                (24, 14)
            } else {
                (20, 20)
            };
            let surf = render_supersampled_icon(kind, w, h, 1, (1.0, 1.0, 1.0, 1.0))
                .expect("supersampled icon must render cleanly");
            assert_eq!(surf.width(), w);
            assert_eq!(surf.height(), h);
            let mut surf = surf;
            let data = surf.data().unwrap();
            let mut opaque_px = 0usize;
            let mut aa_px = 0usize;
            for chunk in data.chunks_exact(4) {
                let a = chunk[3];
                if a > 220 {
                    opaque_px += 1;
                } else if a > 12 {
                    aa_px += 1;
                }
            }
            assert!(
                opaque_px > 4 || aa_px > 8,
                "Icon {kind:?} rendered empty (opaque={opaque_px}, aa={aa_px})"
            );
            assert!(
                aa_px > 4,
                "Icon {kind:?} lacks smooth anti-aliased edge pixels (aa={aa_px})"
            );
        }
    }
}
