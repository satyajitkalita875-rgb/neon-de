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
    Align, Box as GtkBox, DrawingArea, Orientation, Overlay,
    cairo::{self, Format, ImageSurface, LineCap, LineJoin},
    prelude::*,
};

/// All vector icon glyphs used across Quick Settings and its in-place sub-menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QsIconKind {
    Battery { pct: u8, charging: bool },
    Power,
    Wifi { strength: u8 },
    WifiOff,
    Bluetooth,
    BluetoothConnected,
    BluetoothOff,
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
    LogOut,
    AppDrawer,
    SettingsGear,
    Expand,
    Collapse,
    Play,
    Pause,
    SeekBack,
    SeekForward,
    AudioOutput,
    MusicNote,
    Airplane,
    Hotspot,
    ScreenRecord,
    Displays,
    DarkModeHalf,
    BatteryLowPower,
    #[allow(dead_code)]
    Search,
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct CircleBadgeCacheKey {
    kind: Option<QsIconKind>,
    w: i32,
    h: i32,
    icon_px: i32,
    scale: i32,
    fill_packed: u32,
    border_packed: u32,
    glyph_packed: u32,
}

/// 4× supersampled composite circular badge (`circle fill` + optional `1px ring border` +
/// optically-centered vector glyph rendered in ONE single 4× supersampled Cairo pass).
///
/// Live theme, accent, `:hover`, `.active`, and `.connected` colors are read directly from
/// three zero-size CSS probe children (`.neon-qs-circle-fill`, `.neon-qs-circle-border`,
/// `.neon-qs-circle-glyph`), eliminating CSS `border-radius: 999px` aliasing and integer-pixel
/// centering drift across every circular badge and toggle button in Quick Settings.
#[derive(Clone)]
pub struct QsCircleBadge {
    root: Overlay,
    area: DrawingArea,
    kind: Rc<Cell<Option<QsIconKind>>>,
}

impl QsCircleBadge {
    /// Creates a `diameter × diameter` 4× supersampled circular badge with an optically centered
    /// `icon_px` glyph (or a bare supersampled circle backdrop when `kind` is `None`).
    pub fn new(kind: Option<QsIconKind>, diameter: i32, icon_px: i32) -> Self {
        let root = Overlay::new();
        root.add_css_class("neon-qs-ss-circle");
        root.set_size_request(diameter, diameter);
        root.set_hexpand(false);
        root.set_vexpand(false);
        root.set_halign(Align::Center);
        root.set_valign(Align::Center);
        root.set_can_target(false);

        let area = DrawingArea::new();
        area.add_css_class("neon-qs-circle-fill");
        area.set_content_width(diameter);
        area.set_content_height(diameter);
        area.set_size_request(diameter, diameter);
        area.set_hexpand(false);
        area.set_vexpand(false);
        area.set_halign(Align::Center);
        area.set_valign(Align::Center);
        area.set_can_target(false);
        root.set_child(Some(&area));

        let make_probe = |cls: &str, main_area: &DrawingArea| -> GtkBox {
            let p = GtkBox::new(Orientation::Horizontal, 0);
            p.add_css_class(cls);
            p.set_size_request(0, 0);
            p.set_hexpand(false);
            p.set_vexpand(false);
            p.set_halign(Align::Start);
            p.set_valign(Align::Start);
            p.set_can_target(false);
            p.set_focusable(false);
            p.set_opacity(0.0);
            {
                let ma = main_area.clone();
                p.connect_state_flags_changed(move |_, _| {
                    ma.queue_draw();
                });
            }
            {
                let ma = main_area.clone();
                p.connect_notify_local(Some("css-classes"), move |_, _| {
                    ma.queue_draw();
                });
            }
            p
        };
        let border_probe = make_probe("neon-qs-circle-border", &area);
        let glyph_probe = make_probe("neon-qs-circle-glyph", &area);
        root.add_overlay(&border_probe);
        root.add_overlay(&glyph_probe);

        {
            let a = area.clone();
            root.connect_state_flags_changed(move |_, _| {
                a.queue_draw();
            });
        }
        {
            let a = area.clone();
            root.connect_notify_local(Some("css-classes"), move |_, _| {
                a.queue_draw();
            });
        }
        {
            let a = area.clone();
            root.connect_map(move |_| {
                a.queue_draw();
            });
        }

        let kind_cell = Rc::new(Cell::new(kind));
        let cache: Rc<RefCell<Option<(CircleBadgeCacheKey, ImageSurface)>>> =
            Rc::new(RefCell::new(None));

        {
            let kind_c = Rc::clone(&kind_cell);
            let cache_c = Rc::clone(&cache);
            let bp = border_probe.clone();
            let gp = glyph_probe.clone();
            area.set_draw_func(move |widget, cr, w, h| {
                if w <= 0 || h <= 0 {
                    return;
                }
                let scale = widget.scale_factor().clamp(1, 4);
                let fc = widget.color();
                let bc = bp.color();
                let gc = gp.color();
                let fill = (
                    f64::from(fc.red()),
                    f64::from(fc.green()),
                    f64::from(fc.blue()),
                    f64::from(fc.alpha()),
                );
                let border = (
                    f64::from(bc.red()),
                    f64::from(bc.green()),
                    f64::from(bc.blue()),
                    f64::from(bc.alpha()),
                );
                let glyph = (
                    f64::from(gc.red()),
                    f64::from(gc.green()),
                    f64::from(gc.blue()),
                    f64::from(gc.alpha()),
                );
                let key = CircleBadgeCacheKey {
                    kind: kind_c.get(),
                    w,
                    h,
                    icon_px,
                    scale,
                    fill_packed: pack_rgba(fill.0, fill.1, fill.2, fill.3),
                    border_packed: pack_rgba(border.0, border.1, border.2, border.3),
                    glyph_packed: pack_rgba(glyph.0, glyph.1, glyph.2, glyph.3),
                };

                let mut guard = cache_c.borrow_mut();
                let needs_render = guard.as_ref().is_none_or(|(k, _)| *k != key);
                if needs_render {
                    if let Some(surf) = render_supersampled_circle_badge(
                        key.kind,
                        w,
                        h,
                        icon_px,
                        scale,
                        fill,
                        border,
                        glyph,
                    ) {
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
            root,
            area,
            kind: kind_cell,
        }
    }

    pub fn widget(&self) -> &Overlay {
        &self.root
    }

    pub fn set_kind(&self, kind: QsIconKind) {
        if self.kind.get() != Some(kind) {
            self.kind.set(Some(kind));
            self.area.queue_draw();
        }
    }

    pub fn add_css_class(&self, cls: &str) {
        self.root.add_css_class(cls);
        self.area.queue_draw();
    }
}

/// Renders a 4× supersampled circular badge (circle fill + optional 1px ring border +
/// optically-centered vector glyph) and downsamples with exact 4×4 box filtering.
#[allow(clippy::too_many_arguments)]
pub fn render_supersampled_circle_badge(
    kind: Option<QsIconKind>,
    logical_w: i32,
    logical_h: i32,
    icon_px: i32,
    scale_factor: i32,
    fill: (f64, f64, f64, f64),
    border: (f64, f64, f64, f64),
    glyph: (f64, f64, f64, f64),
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

        let px_scale = f64::from(scale_factor * SS);
        let cx = f64::from(sw) * 0.5;
        let cy = f64::from(sh) * 0.5;
        // Inset by 0.45 logical px so the entire smooth anti-aliased outer halo fits cleanly
        // inside the canvas without clipping flat cardinal edges.
        let outer_r = (f64::from(sw.min(sh)) * 0.5 - 0.45 * px_scale).max(1.0);

        if fill.3 > 0.002 {
            cr.set_source_rgba(fill.0, fill.1, fill.2, fill.3);
            cr.new_path();
            cr.arc(cx, cy, outer_r, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }

        if border.3 > 0.002 {
            let bw = 1.0 * px_scale;
            cr.set_source_rgba(border.0, border.1, border.2, border.3);
            cr.set_line_width(bw);
            cr.new_path();
            cr.arc(cx, cy, (outer_r - bw * 0.5).max(0.5), 0.0, 2.0 * PI);
            let _ = cr.stroke();
        }

        if let Some(k) = kind {
            let icon_hi = f64::from(icon_px.max(1)) * px_scale;
            let s = icon_hi / 24.0;
            let _ = cr.save();
            cr.translate(cx - 12.0 * s, cy - 12.0 * s);
            cr.scale(s, s);
            draw_glyph(&cr, k, glyph);
            let _ = cr.restore();
        }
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
                let (nb, ng, nr, na) = optical_crisp_pixel(
                    (b + 8) >> 4,
                    (g + 8) >> 4,
                    (r + 8) >> 4,
                    (a + 8) >> 4,
                );
                dst_data[out_idx] = nb;
                dst_data[out_idx + 1] = ng;
                dst_data[out_idx + 2] = nr;
                dst_data[out_idx + 3] = na;
            }
        }
    }
    dst.mark_dirty();
    Some(dst)
}

fn pack_rgba(r: f64, g: f64, b: f64, a: f64) -> u32 {
    let rb = (r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let gb = (g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let bb = (b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let ab = (a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (rb << 24) | (gb << 16) | (bb << 8) | ab
}

/// Applies a gentle monotonic optical crisp-edge curve to premultiplied coverage so 1× vector
/// glyphs read razor-sharp while preserving smooth multi-level anti-aliasing on diagonals/curves.
fn optical_crisp_pixel(b: u32, g: u32, r: u32, a: u32) -> (u8, u8, u8, u8) {
    if a == 0 {
        return (0, 0, 0, 0);
    }
    if a >= 255 {
        return (b.min(255) as u8, g.min(255) as u8, r.min(255) as u8, 255);
    }
    let af = f64::from(a) / 255.0;
    let crisp_af = af.powf(0.84).clamp(0.0, 1.0);
    let scale = crisp_af / af;
    let na = (crisp_af * 255.0).round().clamp(0.0, 255.0) as u32;
    let nb = (f64::from(b) * scale).round().clamp(0.0, f64::from(na)) as u8;
    let ng = (f64::from(g) * scale).round().clamp(0.0, f64::from(na)) as u8;
    let nr = (f64::from(r) * scale).round().clamp(0.0, f64::from(na)) as u8;
    (nb, ng, nr, na as u8)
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
                let (nb, ng, nr, na) = optical_crisp_pixel(
                    (b + 8) >> 4,
                    (g + 8) >> 4,
                    (r + 8) >> 4,
                    (a + 8) >> 4,
                );
                dst_data[out_idx] = nb;
                dst_data[out_idx + 1] = ng;
                dst_data[out_idx + 2] = nr;
                dst_data[out_idx + 3] = na;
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
            draw_wifi_arcs(cr, strength, (r, g, b, a));
        }
        QsIconKind::WifiOff => {
            cr.push_group();
            draw_wifi_arcs(cr, 100, (r, g, b, a * 0.62));
            // Crisp Material Symbols knockout gap along diagonal slash without touching badge fill
            let _ = cr.save();
            cr.set_operator(cairo::Operator::Clear);
            cr.set_line_width(4.2);
            cr.new_path();
            cr.move_to(3.6, 3.6);
            cr.line_to(20.4, 20.4);
            let _ = cr.stroke();
            let _ = cr.restore();

            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.2);
            cr.new_path();
            cr.move_to(3.6, 3.6);
            cr.line_to(20.4, 20.4);
            let _ = cr.stroke();
            let _ = cr.pop_group_to_source();
            let _ = cr.paint();
        }
        QsIconKind::Bluetooth => {
            draw_bluetooth_rune(cr, 12.0, 5.0, 4.9, 2.15, (r, g, b, a));
        }
        QsIconKind::BluetoothConnected => {
            draw_bluetooth_rune(cr, 12.0, 4.3, 4.4, 2.05, (r, g, b, a));
            // Crisp twin Material Symbols connected-device diamond/dot indicators
            cr.set_source_rgba(r, g, b, a);
            for dx in [3.8_f64, 20.2_f64] {
                cr.new_path();
                cr.arc(dx, 12.0, 1.45, 0.0, 2.0 * PI);
                let _ = cr.fill();
            }
        }
        QsIconKind::BluetoothOff => {
            cr.push_group();
            draw_bluetooth_rune(cr, 12.0, 5.0, 4.9, 2.15, (r, g, b, a * 0.62));
            let _ = cr.save();
            cr.set_operator(cairo::Operator::Clear);
            cr.set_line_width(4.2);
            cr.new_path();
            cr.move_to(3.6, 3.6);
            cr.line_to(20.4, 20.4);
            let _ = cr.stroke();
            let _ = cr.restore();

            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.2);
            cr.new_path();
            cr.move_to(3.6, 3.6);
            cr.line_to(20.4, 20.4);
            let _ = cr.stroke();
            let _ = cr.pop_group_to_source();
            let _ = cr.paint();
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
        QsIconKind::SpeakerLow => {
            draw_speaker_cone(cr, 5.2);
            cr.set_line_width(2.25);
            cr.new_path();
            cr.arc(13.8, 12.0, 4.7, -42.0_f64.to_radians(), 42.0_f64.to_radians());
            let _ = cr.stroke();
        }
        QsIconKind::SpeakerHigh | QsIconKind::SpeakerSmall => {
            draw_speaker_cone(cr, 3.6);
            cr.set_line_width(2.2);
            cr.new_path();
            cr.arc(12.2, 12.0, 4.0, -42.0_f64.to_radians(), 42.0_f64.to_radians());
            let _ = cr.stroke();
            cr.new_path();
            cr.arc(12.2, 12.0, 7.8, -45.0_f64.to_radians(), 45.0_f64.to_radians());
            let _ = cr.stroke();
        }
        QsIconKind::SpeakerMuted => {
            draw_speaker_cone(cr, 3.0);
            cr.set_line_width(2.2);
            cr.new_path();
            cr.move_to(15.0, 9.0);
            cr.line_to(20.6, 15.0);
            cr.move_to(20.6, 9.0);
            cr.line_to(15.0, 15.0);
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
            // Optically centered crescent so its visual mass sits dead-center inside circular buttons.
            let (x1, y1, r1) = (13.1_f64, 10.9_f64, 8.9_f64);
            let (x2, y2, r2) = (17.9_f64, 6.1_f64, 6.9_f64);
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
            // Optically centered Lucide `rotate-cw` circular arrow.
            cr.set_line_width(2.15);
            cr.new_path();
            cr.arc(
                12.0,
                12.5,
                6.6,
                25.0_f64.to_radians(),
                315.0_f64.to_radians(),
            );
            let _ = cr.stroke();

            cr.new_path();
            cr.move_to(16.65, 4.3);
            cr.line_to(16.65, 7.83);
            cr.line_to(13.1, 7.83);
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
            cr.move_to(5.4, 6.5);
            cr.line_to(6.5, 19.2);
            cr.curve_to(6.6, 20.2, 7.3, 20.8, 8.4, 20.8);
            cr.line_to(15.6, 20.8);
            cr.curve_to(16.7, 20.8, 17.4, 20.2, 17.5, 19.2);
            cr.line_to(18.6, 6.5);
            let _ = cr.stroke();

            // Two inner vertical slats with clean spacing at 14px–20px
            cr.set_line_width(1.8);
            cr.new_path();
            cr.move_to(9.8, 10.6);
            cr.line_to(10.1, 16.8);
            cr.move_to(14.2, 10.6);
            cr.line_to(13.9, 16.8);
            let _ = cr.stroke();
        }
        QsIconKind::LogOut => {
            cr.set_line_width(2.15);
            // Open door frame on the left
            cr.new_path();
            cr.move_to(9.5, 4.0);
            cr.line_to(6.0, 4.0);
            cr.arc_negative(6.0, 6.0, 2.0, -PI * 0.5, PI);
            cr.line_to(4.0, 18.0);
            cr.arc_negative(6.0, 18.0, 2.0, PI, PI * 0.5);
            cr.line_to(9.5, 20.0);
            let _ = cr.stroke();

            // Outgoing horizontal shaft + symmetrical chevron arrowhead
            cr.new_path();
            cr.move_to(9.5, 12.0);
            cr.line_to(19.8, 12.0);
            let _ = cr.stroke();

            cr.new_path();
            cr.move_to(15.4, 7.6);
            cr.line_to(19.8, 12.0);
            cr.line_to(15.4, 16.4);
            let _ = cr.stroke();
        }
        QsIconKind::AppDrawer => {
            for &cy in &[5.5_f64, 12.0, 18.5] {
                for &cx in &[5.5_f64, 12.0, 18.5] {
                    cr.new_path();
                    cr.arc(cx, cy, 1.9, 0.0, 2.0 * PI);
                    let _ = cr.fill();
                }
            }
        }
        QsIconKind::SettingsGear => {
            cr.set_line_width(2.35);
            for i in 0..8 {
                let ang = f64::from(i) * (PI / 4.0);
                cr.new_path();
                cr.move_to(12.0 + ang.cos() * 6.3, 12.0 + ang.sin() * 6.3);
                cr.line_to(12.0 + ang.cos() * 9.3, 12.0 + ang.sin() * 9.3);
                let _ = cr.stroke();
            }
            cr.set_line_width(2.2);
            cr.new_path();
            cr.arc(12.0, 12.0, 6.0, 0.0, 2.0 * PI);
            let _ = cr.stroke();
            cr.set_line_width(2.0);
            cr.new_path();
            cr.arc(12.0, 12.0, 2.5, 0.0, 2.0 * PI);
            let _ = cr.stroke();
        }
        QsIconKind::Expand => {
            cr.set_line_width(2.2);
            // Top-right outward arrow
            cr.new_path();
            cr.move_to(14.5, 4.6);
            cr.line_to(19.4, 4.6);
            cr.line_to(19.4, 9.5);
            cr.move_to(13.6, 10.4);
            cr.line_to(19.4, 4.6);
            // Bottom-left outward arrow
            cr.move_to(9.5, 19.4);
            cr.line_to(4.6, 19.4);
            cr.line_to(4.6, 14.5);
            cr.move_to(10.4, 13.6);
            cr.line_to(4.6, 19.4);
            let _ = cr.stroke();
        }
        QsIconKind::Collapse => {
            cr.set_line_width(2.2);
            // Top-right inward arrow
            cr.new_path();
            cr.move_to(19.4, 4.6);
            cr.line_to(13.8, 10.2);
            cr.move_to(13.8, 5.4);
            cr.line_to(13.8, 10.2);
            cr.line_to(18.6, 10.2);
            // Bottom-left inward arrow
            cr.move_to(4.6, 19.4);
            cr.line_to(10.2, 13.8);
            cr.move_to(5.4, 13.8);
            cr.line_to(10.2, 13.8);
            cr.line_to(10.2, 18.6);
            let _ = cr.stroke();
        }
        QsIconKind::Play => {
            cr.new_path();
            cr.move_to(8.4, 6.2);
            cr.curve_to(8.4, 5.2, 9.5, 4.7, 10.4, 5.25);
            cr.line_to(18.6, 10.8);
            cr.curve_to(19.4, 11.35, 19.4, 12.65, 18.6, 13.2);
            cr.line_to(10.4, 18.75);
            cr.curve_to(9.5, 19.3, 8.4, 18.8, 8.4, 17.8);
            cr.close_path();
            let _ = cr.fill();
        }
        QsIconKind::Pause => {
            rounded_rect(cr, 7.2, 5.6, 3.3, 12.8, 1.4);
            let _ = cr.fill();
            rounded_rect(cr, 13.5, 5.6, 3.3, 12.8, 1.4);
            let _ = cr.fill();
        }
        QsIconKind::SeekBack => {
            cr.set_line_width(2.25);
            cr.new_path();
            cr.move_to(11.4, 6.8);
            cr.line_to(6.0, 12.0);
            cr.line_to(11.4, 17.2);
            cr.move_to(17.8, 6.8);
            cr.line_to(12.4, 12.0);
            cr.line_to(17.8, 17.2);
            let _ = cr.stroke();
        }
        QsIconKind::SeekForward => {
            cr.set_line_width(2.25);
            cr.new_path();
            cr.move_to(6.2, 6.8);
            cr.line_to(11.6, 12.0);
            cr.line_to(6.2, 17.2);
            cr.move_to(12.6, 6.8);
            cr.line_to(18.0, 12.0);
            cr.line_to(12.6, 17.2);
            let _ = cr.stroke();
        }
        QsIconKind::AudioOutput => {
            // Bold, well-spaced AirPlay concentric arcs + crisp bottom filled triangle
            let (cx, cy) = (12.0_f64, 11.6_f64);
            cr.set_line_width(2.15);
            for r in [5.4_f64, 8.9] {
                cr.new_path();
                cr.arc(cx, cy, r, PI * 0.74, PI * 2.26);
                let _ = cr.stroke();
            }
            cr.new_path();
            cr.move_to(cx, 12.2);
            cr.line_to(cx + 4.9, 19.0);
            cr.line_to(cx - 4.9, 19.0);
            cr.close_path();
            let _ = cr.fill();
        }
        QsIconKind::Airplane => {
            // Fuller, crisp 45°-swept jet silhouette matching Apple SF clarity
            cr.save().ok();
            cr.translate(12.0, 12.0);
            cr.rotate(-PI * 0.25);
            cr.new_path();
            cr.move_to(10.0, 0.0);
            cr.curve_to(10.0, -1.5, 8.3, -1.9, 6.4, -1.9);
            cr.line_to(2.4, -1.9);
            cr.line_to(-2.2, -9.5);
            cr.line_to(-4.7, -9.5);
            cr.line_to(-2.0, -1.9);
            cr.line_to(-6.0, -1.6);
            cr.line_to(-8.4, -4.8);
            cr.line_to(-10.0, -4.8);
            cr.line_to(-8.6, 0.0);
            cr.line_to(-10.0, 4.8);
            cr.line_to(-8.4, 4.8);
            cr.line_to(-6.0, 1.6);
            cr.line_to(-2.0, 1.9);
            cr.line_to(-4.7, 9.5);
            cr.line_to(-2.2, 9.5);
            cr.line_to(2.4, 1.9);
            cr.line_to(6.4, 1.9);
            cr.curve_to(8.3, 1.9, 10.0, 1.5, 10.0, 0.0);
            cr.close_path();
            let _ = cr.fill();
            cr.restore().ok();
        }
        QsIconKind::Hotspot => {
            // Interlocking chain links with clean knockout gap (grouped so badge backgrounds stay intact)
            cr.push_group();
            cr.save().ok();
            cr.translate(12.0, 12.0);
            cr.rotate(-PI * 0.25);
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.25);
            rounded_rect(cr, -8.8, -3.7, 10.4, 7.4, 3.7);
            let _ = cr.stroke();
            // Punch crisp separation gap before painting the overlapping link
            cr.set_operator(cairo::Operator::Clear);
            cr.set_line_width(4.8);
            rounded_rect(cr, -1.6, -3.7, 10.4, 7.4, 3.7);
            let _ = cr.stroke();
            cr.set_operator(cairo::Operator::Over);
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.25);
            rounded_rect(cr, -1.6, -3.7, 10.4, 7.4, 3.7);
            let _ = cr.stroke();
            cr.restore().ok();
            let _ = cr.pop_group_to_source();
            let _ = cr.paint();
        }
        QsIconKind::ScreenRecord => {
            // Crisp concentric outer ring + balanced filled record dot
            cr.set_line_width(2.05);
            cr.new_path();
            cr.arc(12.0, 12.0, 8.6, 0.0, 2.0 * PI);
            let _ = cr.stroke();
            cr.new_path();
            cr.arc(12.0, 12.0, 4.3, 0.0, 2.0 * PI);
            let _ = cr.fill();
        }
        QsIconKind::Displays => {
            // Overlapping display frames with clean knockout gap (Apple SF rectangle.on.rectangle)
            cr.push_group();
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.05);
            rounded_rect(cr, 7.6, 4.5, 12.4, 9.2, 2.2);
            let _ = cr.stroke();
            cr.set_operator(cairo::Operator::Clear);
            rounded_rect(cr, 2.6, 8.8, 15.0, 11.8, 2.6);
            let _ = cr.fill();
            cr.set_operator(cairo::Operator::Over);
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(2.05);
            rounded_rect(cr, 4.0, 10.2, 12.4, 9.2, 2.2);
            let _ = cr.stroke();
            let _ = cr.pop_group_to_source();
            let _ = cr.paint();
        }
        QsIconKind::DarkModeHalf => {
            // Half-filled contrast circle clipped cleanly to inner radius (zero seam bleed)
            let (cx, cy, rad) = (12.0_f64, 12.0_f64, 8.5_f64);
            cr.set_line_width(2.05);
            cr.new_path();
            cr.arc(cx, cy, rad, 0.0, 2.0 * PI);
            let _ = cr.stroke();
            cr.save().ok();
            cr.new_path();
            cr.arc(cx, cy, rad - 0.1, 0.0, 2.0 * PI);
            cr.clip();
            cr.rectangle(cx, cy - rad, rad + 1.0, rad * 2.0);
            let _ = cr.fill();
            cr.restore().ok();
        }
        QsIconKind::BatteryLowPower => {
            // Crisp horizontal battery outline + bold low-charge pill bar
            cr.set_line_width(1.95);
            rounded_rect(cr, 2.6, 6.6, 16.4, 10.8, 2.8);
            let _ = cr.stroke();
            cr.new_path();
            cr.arc(20.6, 12.0, 1.65, -0.5 * PI, 0.5 * PI);
            let _ = cr.fill();
            rounded_rect(cr, 5.1, 9.1, 4.8, 5.8, 1.2);
            let _ = cr.fill();
        }
        QsIconKind::MusicNote => {
            // Crisp dual-stem eighth note glyph for fallback album artwork
            cr.set_line_width(2.1);
            cr.new_path();
            cr.move_to(9.8, 16.6);
            cr.line_to(9.8, 6.4);
            cr.line_to(18.4, 4.8);
            cr.line_to(18.4, 14.8);
            let _ = cr.stroke();

            cr.new_path();
            cr.save().ok();
            cr.translate(7.4, 17.2);
            cr.scale(1.15, 0.85);
            cr.arc(0.0, 0.0, 2.6, 0.0, 2.0 * PI);
            cr.restore().ok();
            let _ = cr.fill();

            cr.new_path();
            cr.save().ok();
            cr.translate(16.0, 15.4);
            cr.scale(1.15, 0.85);
            cr.arc(0.0, 0.0, 2.6, 0.0, 2.0 * PI);
            cr.restore().ok();
            let _ = cr.fill();
        }
        QsIconKind::Search => {
            cr.set_line_width(2.3);
            cr.new_path();
            cr.arc(10.8, 10.8, 6.5, 0.0, 2.0 * PI);
            let _ = cr.stroke();

            cr.set_line_width(2.35);
            cr.new_path();
            cr.move_to(15.6, 15.6);
            cr.line_to(20.4, 20.4);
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

/// Crisp solid filled rounded speaker cone spanning `[ox .. ox + 8.4]` × `[4.8 .. 19.2]`.
fn draw_speaker_cone(cr: &cairo::Context, ox: f64) {
    cr.new_path();
    // Rear rounded-left rectangle merging smoothly into the flared horn
    cr.move_to(ox + 1.25, 8.7);
    cr.line_to(ox + 3.3, 8.7);
    cr.line_to(ox + 7.2, 5.1);
    cr.curve_to(ox + 7.85, 4.55, ox + 8.4, 4.95, ox + 8.4, 5.75);
    cr.line_to(ox + 8.4, 18.25);
    cr.curve_to(ox + 8.4, 19.05, ox + 7.85, 19.45, ox + 7.2, 18.9);
    cr.line_to(ox + 3.3, 15.3);
    cr.line_to(ox + 1.25, 15.3);
    cr.curve_to(ox + 0.52, 15.3, ox, 14.78, ox, 14.05);
    cr.line_to(ox, 9.95);
    cr.curve_to(ox, 9.22, ox + 0.52, 8.7, ox + 1.25, 8.7);
    cr.close_path();
    let _ = cr.fill();
}

fn draw_mic_body(cr: &cairo::Context) {
    // Solid rounded capsule stays ultra-crisp at 14px–16px and centered at y = 12.0
    rounded_rect(cr, 8.8, 2.1, 6.4, 10.6, 3.2);
    let _ = cr.fill();

    cr.set_line_width(2.15);
    cr.new_path();
    cr.move_to(18.4, 10.1);
    cr.line_to(18.4, 11.1);
    cr.arc(12.0, 11.1, 6.4, 0.0, PI);
    cr.line_to(5.6, 10.1);
    let _ = cr.stroke();

    cr.new_path();
    cr.move_to(12.0, 17.5);
    cr.line_to(12.0, 21.1);
    cr.move_to(8.5, 21.1);
    cr.line_to(15.5, 21.1);
    let _ = cr.stroke();
}

/// Renders crisp Material Symbols Rounded Wi-Fi signal arcs + anchor dot inside a 24×24 viewbox.
fn draw_wifi_arcs(cr: &cairo::Context, strength: u8, rgba: (f64, f64, f64, f64)) {
    let (r, g, b, a) = rgba;
    let cx = 12.0;
    let cy = 19.3;
    let a0 = -132.0_f64.to_radians();
    let a1 = -48.0_f64.to_radians();

    cr.set_line_width(2.35);

    cr.set_source_rgba(r, g, b, a * if strength >= 67 { 1.0 } else { 0.26 });
    cr.new_path();
    cr.arc(cx, cy, 13.5, a0, a1);
    let _ = cr.stroke();

    cr.set_source_rgba(r, g, b, a * if strength >= 34 { 1.0 } else { 0.26 });
    cr.new_path();
    cr.arc(cx, cy, 9.1, a0, a1);
    let _ = cr.stroke();

    cr.set_source_rgba(r, g, b, a * if strength >= 1 { 1.0 } else { 0.26 });
    cr.new_path();
    cr.arc(cx, cy, 4.8, a0, a1);
    let _ = cr.stroke();

    cr.set_source_rgba(r, g, b, a);
    cr.new_path();
    cr.arc(cx, cy, 1.85, 0.0, 2.0 * PI);
    let _ = cr.fill();
}

/// Renders a sleek, balanced Material Symbols Rounded Bluetooth rune inside a 24×24 viewbox.
fn draw_bluetooth_rune(
    cr: &cairo::Context,
    cx: f64,
    left_span: f64,
    right_span: f64,
    stroke_w: f64,
    rgba: (f64, f64, f64, f64),
) {
    let (r, g, b, a) = rgba;
    cr.set_source_rgba(r, g, b, a);
    cr.set_line_width(stroke_w);
    cr.new_path();
    cr.move_to(cx - left_span, 7.4);
    cr.line_to(cx + right_span, 16.4);
    cr.line_to(cx, 21.0);
    cr.line_to(cx, 3.0);
    cr.line_to(cx + right_span, 7.6);
    cr.line_to(cx - left_span, 16.6);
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
            QsIconKind::WifiOff,
            QsIconKind::Bluetooth,
            QsIconKind::BluetoothConnected,
            QsIconKind::BluetoothOff,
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
            QsIconKind::LogOut,
            QsIconKind::AppDrawer,
            QsIconKind::SettingsGear,
            QsIconKind::Expand,
            QsIconKind::Collapse,
            QsIconKind::Play,
            QsIconKind::Pause,
            QsIconKind::SeekBack,
            QsIconKind::SeekForward,
            QsIconKind::AudioOutput,
            QsIconKind::MusicNote,
            QsIconKind::Airplane,
            QsIconKind::Hotspot,
            QsIconKind::ScreenRecord,
            QsIconKind::Displays,
            QsIconKind::DarkModeHalf,
            QsIconKind::BatteryLowPower,
            QsIconKind::Search,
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

    #[test]
    fn audio_icons_are_mathematically_centered_and_high_clarity() {
        let audio_icons = [
            QsIconKind::SpeakerLow,
            QsIconKind::SpeakerHigh,
            QsIconKind::SpeakerSmall,
            QsIconKind::SpeakerMuted,
            QsIconKind::Mic,
            QsIconKind::MicSmall,
            QsIconKind::MicMuted,
        ];
        let size = 24;
        for kind in audio_icons {
            let mut surf = render_supersampled_icon(kind, size, size, 1, (1.0, 1.0, 1.0, 1.0))
                .expect("audio icon must render");
            let stride = surf.stride() as usize;
            let data = surf.data().unwrap();
            let (mut min_x, mut max_x) = (size, 0);
            let (mut min_y, mut max_y) = (size, 0);
            let mut opaque_px = 0usize;
            for y in 0..size {
                for x in 0..size {
                    let a = data[(y as usize) * stride + (x as usize) * 4 + 3];
                    if a >= 48 {
                        min_x = min_x.min(x);
                        max_x = max_x.max(x);
                        min_y = min_y.min(y);
                        max_y = max_y.max(y);
                    }
                    if a >= 220 {
                        opaque_px += 1;
                    }
                }
            }
            let cx = f64::from(min_x + max_x) * 0.5;
            let cy = f64::from(min_y + max_y) * 0.5;
            let target = f64::from(size - 1) * 0.5;
            assert!(
                (cx - target).abs() <= 1.0 && (cy - target).abs() <= 1.0,
                "Audio icon {kind:?} off-center: bbox=({min_x}..={max_x}, {min_y}..={max_y}), center=({cx:.2}, {cy:.2}), target={target:.2}"
            );
            assert!(
                opaque_px >= 24,
                "Audio icon {kind:?} lacks crisp solid core pixels (opaque={opaque_px})"
            );
        }
    }

    #[test]
    fn supersampled_circle_badges_center_icons_and_anti_alias_perimeter() {
        let cases = [
            (QsIconKind::SpeakerSmall, 28, 16),
            (QsIconKind::MicSmall, 28, 16),
            (QsIconKind::Wifi { strength: 100 }, 28, 15),
            (QsIconKind::Bluetooth, 28, 15),
            (QsIconKind::Moon, 44, 19),
            (QsIconKind::Tiling, 44, 19),
            (QsIconKind::LayoutDwindle, 44, 19),
            (QsIconKind::Screenshot, 44, 19),
        ];
        for (kind, dia, icon_px) in cases {
            let mut surf = render_supersampled_circle_badge(
                Some(kind),
                dia,
                dia,
                icon_px,
                1,
                (0.04, 0.52, 1.0, 1.0),
                (1.0, 1.0, 1.0, 0.25),
                (1.0, 1.0, 1.0, 1.0),
            )
            .expect("circle badge must render");
            let stride = surf.stride() as usize;
            let data = surf.data().unwrap();
            let mut perimeter_aa = 0usize;
            let mut sum_w = 0.0_f64;
            let mut sum_x = 0.0_f64;
            let mut sum_y = 0.0_f64;
            for y in 0..dia {
                for x in 0..dia {
                    let off = (y as usize) * stride + (x as usize) * 4;
                    let (b, g, r, a) = (data[off], data[off + 1], data[off + 2], data[off + 3]);
                    if a > 10 && a < 245 {
                        perimeter_aa += 1;
                    }
                    // Detect bright white glyph ink inside the solid blue circle (`r > 120`)
                    if a > 200 && r > 110 && g > 170 && b > 220 {
                        let w = f64::from(r);
                        sum_w += w;
                        sum_x += f64::from(x) * w;
                        sum_y += f64::from(y) * w;
                    }
                }
            }
            assert!(
                perimeter_aa >= (dia as usize),
                "Circle badge {kind:?} lacks smooth 4x supersampled outer perimeter AA (aa={perimeter_aa})"
            );
            assert!(sum_w > 1.0, "Circle badge {kind:?} glyph missing");
            let cx = sum_x / sum_w;
            let cy = sum_y / sum_w;
            let target = f64::from(dia - 1) * 0.5;
            assert!(
                (cx - target).abs() <= 1.15 && (cy - target).abs() <= 1.15,
                "Circle badge {kind:?} optical centroid off-center: ({cx:.2}, {cy:.2}) vs circle center ({target:.2}, {target:.2})"
            );
        }
    }
}
