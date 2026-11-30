//! GNOME 47-Inspired Interactive Screenshot & Screen Record Overlay (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Features:
//! - Drag-to-select, drag-to-move, and corner-resize selection box with translucent dimmed surround,
//!   crystal-clear cutout, circular corner & edge handles, and rounded `W × H` pill badge
//! - Interactive **Window** picker: click any visible window on screen to select it
//! - **Screenshot (Photo)** vs **Screen Record (Video)** capture mode switch right beside the
//!   signature GNOME round shutter/record button, plus optional PipeWire audio capture toggle
//! - Live screen recording powered by `wf-recorder` (`zwlr_screencopy_manager_v1`), saving clean
//!   H.264 MP4s to `~/Videos/Screencasts/`, paired with a pulsing red Top Bar stop indicator

use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    f64::consts::TAU,
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, DrawingArea, EventControllerKey,
    GestureClick, GestureDrag, Label, Orientation, Overlay, Revealer, RevealerTransitionType,
    Separator, gdk, glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{DesktopSnapshot, IpcRequest, WindowInfo};
use neon_system::notifications::{NotificationStore, NotificationUrgency};
use tracing::{info, warn};

use crate::{ipc_bridge::IpcCommandSender, island_visuals::Spring1D};

/// Official Material Design 3 Expressive Fast Spatial spring physics for segmented tab indicators.
/// Leading edge launches ahead with organic overshoot (`zeta = 0.62, omega0 = 26.5`); trailing edge
/// follows slightly behind (`zeta = 0.68, omega0 = 21.5`), producing authentic elastic pill stretch.
const M3_LEAD_ZETA: f64 = 0.62;
const M3_LEAD_OMEGA: f64 = 26.5;
const M3_TRAIL_ZETA: f64 = 0.68;
const M3_TRAIL_OMEGA: f64 = 21.5;
const M3_EFFECTS_ZETA: f64 = 0.96;
const M3_EFFECTS_OMEGA: f64 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabIndicatorStyle {
    AccentMode,
    KindMorph,
}

/// Velocity-preserving Material Design 3 Expressive 2-edge elastic pill spring.
#[derive(Debug, Clone, Copy)]
struct M3TabSpring {
    left: Spring1D,
    right: Spring1D,
    color_t: Spring1D,
    moving_right: bool,
    initialized: bool,
}

impl M3TabSpring {
    const fn new() -> Self {
        Self {
            left: Spring1D::new(0.0),
            right: Spring1D::new(0.0),
            color_t: Spring1D::new(0.0),
            moving_right: true,
            initialized: false,
        }
    }

    fn snap(&mut self, x: f64, w: f64, color_target: f64) {
        self.left.snap(x);
        self.right.snap(x + w);
        self.color_t.snap(color_target);
        self.initialized = true;
    }

    fn retarget(&mut self, x: f64, w: f64, color_target: f64) {
        let next_right = x + w;
        if !self.initialized {
            self.snap(x, w, color_target);
            return;
        }
        let cur_center = (self.left.value + self.right.value) * 0.5;
        let dst_center = (x + next_right) * 0.5;
        self.moving_right = dst_center >= cur_center;
        self.left.set_target(x);
        self.right.set_target(next_right);
        self.color_t.set_target(color_target);
    }

    fn step(&mut self, dt: f64) -> bool {
        let (l_zeta, l_omega, r_zeta, r_omega) = if self.moving_right {
            (M3_TRAIL_ZETA, M3_TRAIL_OMEGA, M3_LEAD_ZETA, M3_LEAD_OMEGA)
        } else {
            (M3_LEAD_ZETA, M3_LEAD_OMEGA, M3_TRAIL_ZETA, M3_TRAIL_OMEGA)
        };
        let a = self.left.step(dt, l_zeta, l_omega, 0.18);
        let b = self.right.step(dt, r_zeta, r_omega, 0.18);
        let c = self.color_t.step(dt, M3_EFFECTS_ZETA, M3_EFFECTS_OMEGA, 0.004);
        a || b || c
    }

    fn is_settled(&self) -> bool {
        self.left.is_settled(0.18)
            && self.right.is_settled(0.18)
            && self.color_t.is_settled(0.004)
    }
}

fn parse_accent_rgb(hex: &str) -> (f64, f64, f64) {
    let h = hex.trim().trim_start_matches('#');
    if h.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&h[0..2], 16),
            u8::from_str_radix(&h[2..4], 16),
            u8::from_str_radix(&h[4..6], 16),
        )
    {
        return (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0);
    }
    (0.039, 0.518, 1.0) // #0A84FF fallback
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Returns the realized `(x, width)` bounds of a segmented tab button in `canvas` coordinates,
/// returning `None` until both the canvas and button have completed initial GTK layout allocation.
fn button_bounds_in_canvas(btn: &Button, canvas: &DrawingArea) -> Option<(f64, f64)> {
    if canvas.width() <= 32 || btn.width() <= 0 {
        return None;
    }
    let bounds = btn.compute_bounds(canvas)?;
    let w = f64::from(bounds.width());
    if w <= 16.0 {
        return None;
    }
    Some((f64::from(bounds.x()), w))
}

/// Animated M3 Expressive sliding pill indicator rendered behind segmented tab buttons via Cairo.
#[derive(Clone)]
struct M3TabIndicator {
    overlay: Overlay,
    canvas: DrawingArea,
    buttons: Rc<Vec<Button>>,
    style: TabIndicatorStyle,
    active_index: Rc<Cell<usize>>,
    spring: Rc<RefCell<M3TabSpring>>,
    running: Rc<Cell<bool>>,
    last_frame_us: Rc<Cell<Option<i64>>>,
    snapshot: Rc<RefCell<Option<DesktopSnapshot>>>,
}

impl M3TabIndicator {
    fn new(
        track_css_class: &str,
        buttons: Vec<Button>,
        style: TabIndicatorStyle,
        snapshot: Rc<RefCell<Option<DesktopSnapshot>>>,
    ) -> Self {
        let overlay = Overlay::new();
        overlay.add_css_class(track_css_class);
        overlay.set_valign(Align::Center);

        let canvas = DrawingArea::new();
        canvas.set_hexpand(true);
        canvas.set_vexpand(true);
        canvas.set_can_target(false);
        overlay.set_child(Some(&canvas));

        let row = GtkBox::new(Orientation::Horizontal, 3);
        row.set_valign(Align::Center);
        for btn in &buttons {
            row.append(btn);
        }
        overlay.add_overlay(&row);
        overlay.set_measure_overlay(&row, true);

        let buttons_rc = Rc::new(buttons);
        let active_index = Rc::new(Cell::new(0usize));
        let spring = Rc::new(RefCell::new(M3TabSpring::new()));
        let running = Rc::new(Cell::new(false));
        let last_frame_us = Rc::new(Cell::new(None));

        {
            let sp_draw = Rc::clone(&spring);
            let btns_draw = Rc::clone(&buttons_rc);
            let idx_draw = Rc::clone(&active_index);
            let run_draw = Rc::clone(&running);
            let snap_draw = Rc::clone(&snapshot);
            canvas.set_draw_func(move |area, cr, w, h| {
                let wf = f64::from(w);
                let hf = f64::from(h);
                if wf <= 32.0 || hf < 8.0 {
                    return;
                }
                // Lazily snap on first realized layout frame, and self-heal if settled button
                // geometry ever changes (e.g. DPI/font change or toolbar resize).
                let mut sp = sp_draw.borrow_mut();
                if let Some(btn) = btns_draw.get(idx_draw.get())
                    && let Some((bx, bw)) = button_bounds_in_canvas(btn, area)
                {
                    if !sp.initialized {
                        let c_target =
                            if style == TabIndicatorStyle::KindMorph && idx_draw.get() == 1 {
                                1.0
                            } else {
                                0.0
                            };
                        sp.snap(bx, bw, c_target);
                    } else if !run_draw.get()
                        && ((sp.left.target - bx).abs() > 1.0
                            || (sp.right.target - (bx + bw)).abs() > 1.0)
                    {
                        let c_target = sp.color_t.target;
                        sp.snap(bx, bw, c_target);
                    }
                }
                if !sp.initialized {
                    return;
                }
                let x0 = sp.left.value.clamp(0.5, (wf - 8.0).max(0.5));
                let x1 = sp.right.value.clamp(x0 + 8.0, (wf - 0.5).max(x0 + 8.0));
                let pw = (x1 - x0).max(8.0);
                let ph = (hf - 1.0).max(8.0);
                let py = 0.5;
                let radius = ph * 0.5;
                let color_t = sp.color_t.value.clamp(0.0, 1.0);
                let vel_glow = ((sp.left.velocity.abs() + sp.right.velocity.abs()) / 950.0)
                    .clamp(0.0, 1.0);
                drop(sp);

                let (is_light, accent_hex) = snap_draw
                    .borrow()
                    .as_ref()
                    .map(|s| {
                        (
                            s.appearance.theme == "neon_light" || s.appearance.theme == "light",
                            s.appearance.accent_color.clone(),
                        )
                    })
                    .unwrap_or((false, "#0A84FF".into()));

                cr.set_antialias(gtk4::cairo::Antialias::Best);
                rounded_rect_path(cr, x0, py, pw, ph, radius);

                match style {
                    TabIndicatorStyle::AccentMode => {
                        let (ar, ag, ab) = parse_accent_rgb(&accent_hex);
                        let lift = 0.15 + 0.07 * vel_glow;
                        let hi = (lerp(ar, 1.0, lift), lerp(ag, 1.0, lift), lerp(ab, 1.0, lift));
                        let lo = (
                            lerp(ar, 0.024, 0.16),
                            lerp(ag, 0.047, 0.16),
                            lerp(ab, 0.094, 0.16),
                        );
                        let grad = gtk4::cairo::LinearGradient::new(x0, py, x0 + pw, py + ph);
                        grad.add_color_stop_rgba(0.0, hi.0, hi.1, hi.2, 1.0);
                        grad.add_color_stop_rgba(0.58, ar, ag, ab, 1.0);
                        grad.add_color_stop_rgba(1.0, lo.0, lo.1, lo.2, 1.0);
                        let _ = cr.set_source(&grad);
                        let _ = cr.fill_preserve();

                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.22 + 0.10 * vel_glow);
                        cr.set_line_width(1.0);
                        let _ = cr.stroke();
                    }
                    TabIndicatorStyle::KindMorph => {
                        let (base_r, base_g, base_b, base_a) = if is_light {
                            (0.059, 0.090, 0.165, 0.11)
                        } else {
                            (1.0, 1.0, 1.0, 0.13)
                        };
                        let (rec_r, rec_g, rec_b, rec_a) = (0.937, 0.267, 0.267, 0.23);
                        cr.set_source_rgba(
                            lerp(base_r, rec_r, color_t),
                            lerp(base_g, rec_g, color_t),
                            lerp(base_b, rec_b, color_t),
                            (lerp(base_a, rec_a, color_t) + 0.05 * vel_glow).min(0.45),
                        );
                        let _ = cr.fill_preserve();

                        let (br0, bg0, bb0, ba0) = if is_light {
                            (0.059, 0.090, 0.165, 0.14)
                        } else {
                            (1.0, 1.0, 1.0, 0.14)
                        };
                        let (br1, bg1, bb1, ba1) = (0.973, 0.443, 0.443, 0.44);
                        cr.set_source_rgba(
                            lerp(br0, br1, color_t),
                            lerp(bg0, bg1, color_t),
                            lerp(bb0, bb1, color_t),
                            (lerp(ba0, ba1, color_t) + 0.10 * vel_glow).min(0.70),
                        );
                        cr.set_line_width(1.0);
                        let _ = cr.stroke();
                    }
                }
            });
        }

        Self {
            overlay,
            canvas,
            buttons: buttons_rc,
            style,
            active_index,
            spring,
            running,
            last_frame_us,
            snapshot,
        }
    }

    fn widget(&self) -> &Overlay {
        &self.overlay
    }

    fn snap_to_active(&self) {
        let idx = self.active_index.get();
        let color_target = if self.style == TabIndicatorStyle::KindMorph && idx == 1 {
            1.0
        } else {
            0.0
        };
        if let Some(btn) = self.buttons.get(idx)
            && let Some((bx, bw)) = button_bounds_in_canvas(btn, &self.canvas)
        {
            self.spring.borrow_mut().snap(bx, bw, color_target);
        } else {
            self.spring.borrow_mut().initialized = false;
        }
        self.canvas.queue_draw();
    }

    fn select(&self, index: usize, color_target: f64) {
        let prev = self.active_index.get();
        self.active_index.set(index);
        let (motion_on, speed_scale) = self
            .snapshot
            .borrow()
            .as_ref()
            .map(|s| {
                (
                    s.effects.enabled && !s.effects.reduced_motion,
                    f64::from(s.effects.speed_scale.clamp(0.5, 2.5)),
                )
            })
            .unwrap_or((true, 1.0));

        let Some(btn) = self.buttons.get(index) else {
            return;
        };
        if let Some((x, w)) = button_bounds_in_canvas(btn, &self.canvas) {
            if !motion_on || prev == index && self.spring.borrow().is_settled() {
                self.spring.borrow_mut().snap(x, w, color_target);
                self.canvas.queue_draw();
                return;
            }
            self.spring.borrow_mut().retarget(x, w, color_target);
            self.ensure_tick(speed_scale);
        } else {
            // Layout not ready yet (e.g. before first open frame): snap cleanly on next paint.
            self.spring.borrow_mut().initialized = false;
            self.canvas.queue_draw();
        }
    }

    fn ensure_tick(&self, initial_speed: f64) {
        if self.running.get() {
            return;
        }
        self.running.set(true);
        self.last_frame_us.set(None);
        let sp = Rc::clone(&self.spring);
        let run = Rc::clone(&self.running);
        let last_us = Rc::clone(&self.last_frame_us);
        let snap = Rc::clone(&self.snapshot);
        let btns = Rc::clone(&self.buttons);
        let idx = Rc::clone(&self.active_index);
        self.canvas.add_tick_callback(move |area, clock| {
            let now = clock.frame_time();
            let raw_dt = match last_us.get() {
                Some(prev) if now > prev => (now - prev) as f64 / 1_000_000.0,
                _ => 1.0 / 60.0,
            };
            last_us.set(Some(now));
            let speed = snap
                .borrow()
                .as_ref()
                .map(|s| f64::from(s.effects.speed_scale.clamp(0.5, 2.5)))
                .unwrap_or(initial_speed);
            // Track live button bounds in case the toolbar width animates (e.g. Audio revealer).
            let mut guard = sp.borrow_mut();
            if let Some(btn) = btns.get(idx.get())
                && let Some((x, w)) = button_bounds_in_canvas(btn, area)
            {
                guard.left.set_target(x);
                guard.right.set_target(x + w);
            }
            let active = guard.step((raw_dt * speed).min(0.05));
            drop(guard);
            area.queue_draw();
            if active {
                glib::ControlFlow::Continue
            } else {
                run.set(false);
                last_us.set(None);
                glib::ControlFlow::Break
            }
        });
    }
}

/// Crisp 4× supersampled vector glyph kinds for the Screen Capture toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShotIconKind {
    Selection,
    Screen,
    Window,
    Audio,
    Close,
    Camera,
    Video,
    RecordDot,
}

/// Self-contained 4× supersampled anti-aliased Cairo icon matching `qs_icons.rs` visual clarity.
#[derive(Clone)]
struct ShotVectorIcon {
    area: DrawingArea,
    kind: Rc<Cell<ShotIconKind>>,
}

impl ShotVectorIcon {
    fn new(kind: ShotIconKind, size: i32) -> Self {
        let area = DrawingArea::new();
        area.set_content_width(size);
        area.set_content_height(size);
        area.set_size_request(size, size);
        area.set_halign(Align::Center);
        area.set_valign(Align::Center);
        area.set_hexpand(false);
        area.set_vexpand(false);
        area.set_can_target(false);

        let kind_rc = Rc::new(Cell::new(kind));
        let kind_draw = Rc::clone(&kind_rc);
        area.set_draw_func(move |widget, cr, w, h| {
            let color = widget.color();
            let rgba = (
                f64::from(color.red()),
                f64::from(color.green()),
                f64::from(color.blue()),
                f64::from(color.alpha()),
            );
            let scale = widget.scale_factor().max(1);
            if let Some(surf) = render_shot_icon_supersampled(kind_draw.get(), w, h, scale, rgba) {
                let _ = cr.save();
                cr.scale(1.0 / f64::from(scale), 1.0 / f64::from(scale));
                let _ = cr.set_source_surface(&surf, 0.0, 0.0);
                cr.paint().ok();
                let _ = cr.restore();
            }
        });

        Self {
            area,
            kind: kind_rc,
        }
    }

    fn set_kind(&self, kind: ShotIconKind) {
        if self.kind.get() != kind {
            self.kind.set(kind);
            self.area.queue_draw();
        }
    }

    fn widget(&self) -> &DrawingArea {
        &self.area
    }
}

fn render_shot_icon_supersampled(
    kind: ShotIconKind,
    w: i32,
    h: i32,
    scale: i32,
    rgba: (f64, f64, f64, f64),
) -> Option<gtk4::cairo::ImageSurface> {
    let dst_w = (w * scale).max(1);
    let dst_h = (h * scale).max(1);
    let ss = 4_i32;
    let src_w = dst_w * ss;
    let src_h = dst_h * ss;

    let mut src = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, src_w, src_h).ok()?;
    {
        let cr = gtk4::cairo::Context::new(&src).ok()?;
        cr.set_antialias(gtk4::cairo::Antialias::Best);
        cr.set_line_cap(gtk4::cairo::LineCap::Round);
        cr.set_line_join(gtk4::cairo::LineJoin::Round);
        let side = f64::from(src_w.min(src_h));
        let ox = (f64::from(src_w) - side) * 0.5;
        let oy = (f64::from(src_h) - side) * 0.5;
        cr.translate(ox, oy);
        cr.scale(side / 24.0, side / 24.0);
        draw_shot_glyph(&cr, kind, rgba);
    }
    src.flush();

    let src_stride = src.stride() as usize;
    let src_data = src.data().ok()?;
    let mut dst = gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, dst_w, dst_h).ok()?;
    let dst_stride = dst.stride() as usize;
    {
        let mut dst_data = dst.data().ok()?;
        for y in 0..(dst_h as usize) {
            for x in 0..(dst_w as usize) {
                let (mut b, mut g, mut r, mut a) = (0u32, 0u32, 0u32, 0u32);
                for sy in 0..4 {
                    let row = (y * 4 + sy) * src_stride;
                    for sx in 0..4 {
                        let idx = row + (x * 4 + sx) * 4;
                        b += u32::from(src_data[idx]);
                        g += u32::from(src_data[idx + 1]);
                        r += u32::from(src_data[idx + 2]);
                        a += u32::from(src_data[idx + 3]);
                    }
                }
                let out = y * dst_stride + x * 4;
                dst_data[out] = ((b + 8) >> 4) as u8;
                dst_data[out + 1] = ((g + 8) >> 4) as u8;
                dst_data[out + 2] = ((r + 8) >> 4) as u8;
                dst_data[out + 3] = ((a + 8) >> 4) as u8;
            }
        }
    }
    dst.mark_dirty();
    Some(dst)
}

fn draw_shot_glyph(cr: &gtk4::cairo::Context, kind: ShotIconKind, (r, g, b, a): (f64, f64, f64, f64)) {
    cr.set_source_rgba(r, g, b, a);
    match kind {
        ShotIconKind::Selection => {
            cr.set_line_width(2.1);
            // 4 crisp rounded corner brackets framing a selection crop box
            let brackets = [
                ((3.5, 8.2), (3.5, 5.2), (3.5, 3.5), (5.2, 3.5), (8.2, 3.5)),
                ((15.8, 3.5), (18.8, 3.5), (20.5, 3.5), (20.5, 5.2), (20.5, 8.2)),
                ((20.5, 15.8), (20.5, 18.8), (20.5, 20.5), (18.8, 20.5), (15.8, 20.5)),
                ((8.2, 20.5), (5.2, 20.5), (3.5, 20.5), (3.5, 18.8), (3.5, 15.8)),
            ];
            for (p0, p1, c, p2, p3) in brackets {
                cr.new_path();
                cr.move_to(p0.0, p0.1);
                cr.line_to(p1.0, p1.1);
                cr.curve_to(c.0, c.1, c.0, c.1, p2.0, p2.1);
                cr.line_to(p3.0, p3.1);
                let _ = cr.stroke();
            }
            // Subtle center crosshair
            cr.set_source_rgba(r, g, b, a * 0.72);
            cr.new_path();
            cr.move_to(9.5, 12.0);
            cr.line_to(14.5, 12.0);
            cr.move_to(12.0, 9.5);
            cr.line_to(12.0, 14.5);
            cr.set_line_width(1.7);
            let _ = cr.stroke();
        }
        ShotIconKind::Screen => {
            cr.set_line_width(2.05);
            rounded_rect_path(cr, 2.6, 3.8, 18.8, 13.0, 2.4);
            let _ = cr.stroke();
            cr.new_path();
            cr.move_to(8.5, 20.4);
            cr.line_to(15.5, 20.4);
            cr.move_to(12.0, 16.8);
            cr.line_to(12.0, 20.4);
            let _ = cr.stroke();
        }
        ShotIconKind::Window => {
            cr.set_line_width(2.05);
            rounded_rect_path(cr, 2.8, 4.0, 18.4, 16.0, 2.8);
            let _ = cr.stroke();
            cr.new_path();
            cr.move_to(3.2, 8.8);
            cr.line_to(20.8, 8.8);
            cr.set_line_width(1.65);
            let _ = cr.stroke();
            for cx in [6.2, 8.8, 11.4] {
                cr.new_path();
                cr.arc(cx, 6.4, 0.85, 0.0, TAU);
                let _ = cr.fill();
            }
        }
        ShotIconKind::Audio => {
            cr.set_line_width(2.05);
            rounded_rect_path(cr, 9.0, 2.8, 6.0, 10.6, 3.0);
            let _ = cr.stroke();
            cr.new_path();
            cr.arc(12.0, 10.8, 6.2, 0.0, std::f64::consts::PI);
            let _ = cr.stroke();
            cr.new_path();
            cr.move_to(12.0, 17.0);
            cr.line_to(12.0, 21.0);
            cr.move_to(8.6, 21.0);
            cr.line_to(15.4, 21.0);
            let _ = cr.stroke();
        }
        ShotIconKind::Close => {
            cr.set_line_width(2.3);
            cr.new_path();
            cr.move_to(6.8, 6.8);
            cr.line_to(17.2, 17.2);
            cr.move_to(17.2, 6.8);
            cr.line_to(6.8, 17.2);
            let _ = cr.stroke();
        }
        ShotIconKind::Camera => {
            cr.set_line_width(2.1);
            cr.new_path();
            cr.move_to(4.2, 7.0);
            cr.line_to(7.4, 7.0);
            cr.line_to(9.1, 4.3);
            cr.line_to(14.9, 4.3);
            cr.line_to(16.6, 7.0);
            cr.line_to(19.8, 7.0);
            cr.arc(19.8, 9.0, 2.0, -std::f64::consts::FRAC_PI_2, 0.0);
            cr.line_to(21.8, 17.6);
            cr.arc(19.8, 17.6, 2.0, 0.0, std::f64::consts::FRAC_PI_2);
            cr.line_to(4.2, 19.6);
            cr.arc(4.2, 17.6, 2.0, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
            cr.line_to(2.2, 9.0);
            cr.arc(
                4.2,
                9.0,
                2.0,
                std::f64::consts::PI,
                std::f64::consts::PI * 1.5,
            );
            cr.close_path();
            let _ = cr.stroke();
            cr.new_path();
            cr.arc(12.0, 13.0, 3.6, 0.0, TAU);
            let _ = cr.stroke();
        }
        ShotIconKind::Video => {
            cr.set_line_width(2.05);
            rounded_rect_path(cr, 2.4, 6.2, 13.6, 11.6, 2.6);
            let _ = cr.stroke();
            cr.new_path();
            cr.move_to(16.2, 10.2);
            cr.line_to(21.4, 7.2);
            cr.line_to(21.4, 16.8);
            cr.line_to(16.2, 13.8);
            cr.close_path();
            let _ = cr.stroke();
        }
        ShotIconKind::RecordDot => {
            cr.new_path();
            cr.arc(12.0, 12.0, 6.2, 0.0, TAU);
            let _ = cr.fill();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureMode {
    Selection,
    Screen,
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureKind {
    Screenshot,
    Record,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragAction {
    None,
    NewSelection,
    MoveBox,
    ResizeTL,
    ResizeTR,
    ResizeBL,
    ResizeBR,
}

#[derive(Debug, Clone, Copy)]
struct SelState {
    mode: CaptureMode,
    kind: CaptureKind,
    record_audio: bool,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    drag_action: DragAction,
    drag_start_x: f64,
    drag_start_y: f64,
    orig_x0: f64,
    orig_y0: f64,
    orig_x1: f64,
    orig_y1: f64,
    selected_window_id: Option<u64>,
}

impl SelState {
    fn rect(&self) -> (f64, f64, f64, f64) {
        let rx = self.x0.min(self.x1);
        let ry = self.y0.min(self.y1);
        let rw = (self.x1 - self.x0).abs().max(32.0);
        let rh = (self.y1 - self.y0).abs().max(32.0);
        (rx, ry, rw, rh)
    }

    fn normalize(&mut self) {
        let (rx, ry, rw, rh) = self.rect();
        self.x0 = rx;
        self.y0 = ry;
        self.x1 = rx + rw;
        self.y1 = ry + rh;
    }
}

struct ActiveRecording {
    child: Child,
    path: PathBuf,
    started_at: Instant,
}

/// Interactive Liquid Glass Screenshot & Screen Record overlay.
///
/// Uses a fullscreen selection/cutout canvas (`"neon-screenshot-ui"`) paired with a dedicated
/// tight-fitting floating toolbar window (`"neon-screenshot-bar"`) so `neon-renderer` applies
/// real-time GPU Gaussian Liquid Glass blur strictly behind the toolbar, matching Control Center.
#[derive(Clone)]
pub struct ScreenshotOverlay {
    window: ApplicationWindow,
    bar_window: ApplicationWindow,
    toolbar: GtkBox,
    anim_gen: Rc<Cell<u64>>,
    drawing_area: DrawingArea,
    state: Rc<RefCell<SelState>>,
    mode_sel_btn: Button,
    mode_scr_btn: Button,
    mode_win_btn: Button,
    mode_indicator: M3TabIndicator,
    kind_photo_btn: Button,
    kind_video_btn: Button,
    kind_indicator: M3TabIndicator,
    audio_revealer: Revealer,
    audio_toggle_btn: Button,
    shutter_btn: Button,
    shutter_icon: ShotVectorIcon,
    stop_rec_btn: Button,
    hint_label: Label,
    last_snapshot: Rc<RefCell<Option<DesktopSnapshot>>>,
    recording: Rc<RefCell<Option<ActiveRecording>>>,
    notif_store: Arc<NotificationStore>,
    ipc: IpcCommandSender,
}

impl ScreenshotOverlay {
    pub fn build(
        app: &Application,
        ipc: IpcCommandSender,
        notif_store: Arc<NotificationStore>,
    ) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Screenshot & Screen Record")
            .decorated(false)
            .build();
        window.add_css_class("neon-screenshot-window");

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-screenshot-ui"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let state = Rc::new(RefCell::new(SelState {
            mode: CaptureMode::Selection,
            kind: CaptureKind::Screenshot,
            record_audio: false,
            x0: 360.0,
            y0: 200.0,
            x1: 1160.0,
            y1: 720.0,
            drag_action: DragAction::None,
            drag_start_x: 0.0,
            drag_start_y: 0.0,
            orig_x0: 360.0,
            orig_y0: 200.0,
            orig_x1: 1160.0,
            orig_y1: 720.0,
            selected_window_id: None,
        }));
        let last_snapshot: Rc<RefCell<Option<DesktopSnapshot>>> = Rc::new(RefCell::new(None));
        let recording: Rc<RefCell<Option<ActiveRecording>>> = Rc::new(RefCell::new(None));

        // Dedicated tight-fitting Liquid Glass toolbar window rendered above the selection canvas
        // with true real-time GPU frosted backdrop blur (matching Control Center / Quick Settings).
        let bar_window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Capture Controls")
            .decorated(false)
            .resizable(false)
            .build();
        bar_window.add_css_class("neon-screenshot-window");
        if gtk4_layer_shell::is_supported() {
            bar_window.init_layer_shell();
            bar_window.set_namespace(Some("neon-screenshot-bar"));
            bar_window.set_layer(Layer::Overlay);
            bar_window.set_anchor(Edge::Bottom, true);
            bar_window.set_margin(Edge::Bottom, 18);
            bar_window.set_exclusive_zone(-1);
            bar_window.set_keyboard_mode(KeyboardMode::None);
        }

        // Fullscreen Cairo canvas drawing dimmed surround + crisp selection/window cutout
        let drawing_area = DrawingArea::new();
        drawing_area.set_hexpand(true);
        drawing_area.set_vexpand(true);
        {
            let st = Rc::clone(&state);
            let snap_ref = Rc::clone(&last_snapshot);
            drawing_area.set_draw_func(move |_, cr, w, h| {
                cr.set_antialias(gtk4::cairo::Antialias::Best);
                if let Ok(mut fo) = gtk4::cairo::FontOptions::new() {
                    fo.set_antialias(gtk4::cairo::Antialias::Subpixel);
                    fo.set_subpixel_order(gtk4::cairo::SubpixelOrder::Rgb);
                    fo.set_hint_style(gtk4::cairo::HintStyle::Slight);
                    fo.set_hint_metrics(gtk4::cairo::HintMetrics::Off);
                    cr.set_font_options(&fo);
                }
                let wf = f64::from(w);
                let hf = f64::from(h);
                let cur = *st.borrow();
                let is_record = cur.kind == CaptureKind::Record;
                let is_light = snap_ref.borrow().as_ref().is_some_and(|s| {
                    s.appearance.theme == "neon_light" || s.appearance.theme == "light"
                });

                match cur.mode {
                    CaptureMode::Screen => {
                        cr.set_source_rgba(0.0, 0.0, 0.0, 0.16);
                        cr.rectangle(0.0, 0.0, wf, hf);
                        let _ = cr.fill();

                        if is_record {
                            cr.set_source_rgba(0.95, 0.30, 0.30, 0.90);
                        } else {
                            cr.set_source_rgba(1.0, 1.0, 1.0, 0.88);
                        }
                        cr.set_line_width(4.0);
                        cr.rectangle(2.0, 2.0, wf - 4.0, hf - 4.0);
                        let _ = cr.stroke();

                        let badge = if is_record {
                            format!("REC  Full Screen  {w} x {h}")
                        } else {
                            format!("Full Screen  {w} x {h}")
                        };
                        draw_pill_badge(cr, (wf - 220.0) * 0.5, 46.0, &badge, is_record, is_light);
                    }
                    CaptureMode::Selection => {
                        let (rx, ry, rw, rh) = cur.rect();
                        let label = if is_record {
                            let ew = ((rw.round() as i32) & !1).max(2);
                            let eh = ((rh.round() as i32) & !1).max(2);
                            format!("REC  {ew} x {eh}")
                        } else {
                            format!("{:.0} x {:.0}", rw, rh)
                        };
                        draw_cutout_mask(
                            cr, wf, hf, rx, ry, rw, rh, true, is_record, is_light, &label,
                        );
                    }
                    CaptureMode::Window => {
                        if let Some((wx, wy, ww, wh, title)) =
                            selected_window_rect(&snap_ref, cur.selected_window_id)
                        {
                            let short: String = title.chars().take(24).collect();
                            let label = if is_record {
                                format!("REC  {short}")
                            } else {
                                format!("{short}  {:.0}x{:.0}", ww, wh)
                            };
                            draw_cutout_mask(
                                cr, wf, hf, wx, wy, ww, wh, false, is_record, is_light, &label,
                            );
                        } else {
                            cr.set_source_rgba(0.0, 0.0, 0.0, 0.38);
                            cr.rectangle(0.0, 0.0, wf, hf);
                            let _ = cr.fill();
                            draw_pill_badge(
                                cr,
                                (wf - 200.0) * 0.5,
                                46.0,
                                "No open window to capture",
                                false,
                                is_light,
                            );
                        }
                    }
                }
            });
        }

        // Interactive drag gesture: resize corners, move box, or draw fresh selection
        let drag = GestureDrag::new();
        {
            let st = Rc::clone(&state);
            let da = drawing_area.clone();
            drag.connect_drag_begin(move |_, x, y| {
                let mut s = st.borrow_mut();
                if s.mode != CaptureMode::Selection {
                    return;
                }
                s.normalize();
                let (rx, ry, rw, rh) = s.rect();
                let handle_r = 20.0;
                let near = |hx: f64, hy: f64| ((x - hx).hypot(y - hy)) <= handle_r;

                s.drag_start_x = x;
                s.drag_start_y = y;
                s.orig_x0 = rx;
                s.orig_y0 = ry;
                s.orig_x1 = rx + rw;
                s.orig_y1 = ry + rh;

                if near(rx, ry) {
                    s.drag_action = DragAction::ResizeTL;
                } else if near(rx + rw, ry) {
                    s.drag_action = DragAction::ResizeTR;
                } else if near(rx, ry + rh) {
                    s.drag_action = DragAction::ResizeBL;
                } else if near(rx + rw, ry + rh) {
                    s.drag_action = DragAction::ResizeBR;
                } else if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                    s.drag_action = DragAction::MoveBox;
                } else {
                    s.drag_action = DragAction::NewSelection;
                    s.x0 = x;
                    s.y0 = y;
                    s.x1 = x + 2.0;
                    s.y1 = y + 2.0;
                }
                da.queue_draw();
            });
        }
        {
            let st = Rc::clone(&state);
            let da = drawing_area.clone();
            drag.connect_drag_update(move |_, dx, dy| {
                let mut s = st.borrow_mut();
                if s.mode != CaptureMode::Selection {
                    return;
                }
                let max_w = f64::from(da.width().max(640));
                let max_h = f64::from(da.height().max(480));
                match s.drag_action {
                    DragAction::None => return,
                    DragAction::NewSelection => {
                        s.x1 = (s.drag_start_x + dx).clamp(0.0, max_w);
                        s.y1 = (s.drag_start_y + dy).clamp(0.0, max_h);
                    }
                    DragAction::MoveBox => {
                        let bw = s.orig_x1 - s.orig_x0;
                        let bh = s.orig_y1 - s.orig_y0;
                        let nx = (s.orig_x0 + dx).clamp(0.0, (max_w - bw).max(0.0));
                        let ny = (s.orig_y0 + dy).clamp(0.0, (max_h - bh).max(0.0));
                        s.x0 = nx;
                        s.y0 = ny;
                        s.x1 = nx + bw;
                        s.y1 = ny + bh;
                    }
                    DragAction::ResizeTL => {
                        s.x0 = (s.orig_x0 + dx).clamp(0.0, s.orig_x1 - 32.0);
                        s.y0 = (s.orig_y0 + dy).clamp(0.0, s.orig_y1 - 32.0);
                    }
                    DragAction::ResizeTR => {
                        s.x1 = (s.orig_x1 + dx).clamp(s.orig_x0 + 32.0, max_w);
                        s.y0 = (s.orig_y0 + dy).clamp(0.0, s.orig_y1 - 32.0);
                    }
                    DragAction::ResizeBL => {
                        s.x0 = (s.orig_x0 + dx).clamp(0.0, s.orig_x1 - 32.0);
                        s.y1 = (s.orig_y1 + dy).clamp(s.orig_y0 + 32.0, max_h);
                    }
                    DragAction::ResizeBR => {
                        s.x1 = (s.orig_x1 + dx).clamp(s.orig_x0 + 32.0, max_w);
                        s.y1 = (s.orig_y1 + dy).clamp(s.orig_y0 + 32.0, max_h);
                    }
                }
                da.queue_draw();
            });
        }
        {
            let st = Rc::clone(&state);
            drag.connect_drag_end(move |_, _, _| {
                let mut s = st.borrow_mut();
                s.normalize();
                s.drag_action = DragAction::None;
            });
        }
        drawing_area.add_controller(drag);

        // Click on any visible window in Window mode to select it
        let click_pick = GestureClick::new();
        {
            let st = Rc::clone(&state);
            let snap_ref = Rc::clone(&last_snapshot);
            let da = drawing_area.clone();
            click_pick.connect_pressed(move |_, _, x, y| {
                let mode = st.borrow().mode;
                if mode != CaptureMode::Window {
                    return;
                }
                if let Some(win_id) = pick_window_at(&snap_ref, x, y) {
                    st.borrow_mut().selected_window_id = Some(win_id);
                    da.queue_draw();
                }
            });
        }
        drawing_area.add_controller(click_pick);
        window.set_child(Some(&drawing_area));

        // =========================================================================
        // Refined Floating Bottom Capture & Screen Record Toolbar
        // =========================================================================
        let bar_surface = GtkBox::new(Orientation::Vertical, 0);
        bar_surface.add_css_class("neon-shot-bar-surface");
        bar_surface.set_halign(Align::Center);
        bar_surface.set_valign(Align::Center);

        let toolbar = GtkBox::new(Orientation::Vertical, 11);
        toolbar.add_css_class("neon-gnome-shot-bar");
        toolbar.add_css_class("shot-closed");
        toolbar.set_halign(Align::Center);
        toolbar.set_valign(Align::Center);

        // Top row: [Selection | Screen | Window] M3 spring segmented pill + Audio revealer + round Close button
        let mode_row = GtkBox::new(Orientation::Horizontal, 8);
        mode_row.set_halign(Align::Center);
        mode_row.set_valign(Align::Center);

        let mode_sel_btn = make_mode_btn(ShotIconKind::Selection, "Selection");
        mode_sel_btn.add_css_class("active");
        let mode_scr_btn = make_mode_btn(ShotIconKind::Screen, "Screen");
        let mode_win_btn = make_mode_btn(ShotIconKind::Window, "Window");
        let mode_indicator = M3TabIndicator::new(
            "neon-shot-mode-track",
            vec![
                mode_sel_btn.clone(),
                mode_scr_btn.clone(),
                mode_win_btn.clone(),
            ],
            TabIndicatorStyle::AccentMode,
            Rc::clone(&last_snapshot),
        );

        let audio_toggle_btn = make_mode_btn(ShotIconKind::Audio, "Audio");
        audio_toggle_btn.add_css_class("neon-shot-toggle-btn");
        audio_toggle_btn
            .set_tooltip_text(Some("Include system / microphone audio in screen recording"));
        let audio_revealer = Revealer::new();
        audio_revealer.set_transition_type(RevealerTransitionType::SlideLeft);
        audio_revealer.set_transition_duration(240);
        audio_revealer.set_valign(Align::Center);
        audio_revealer.set_reveal_child(false);
        audio_revealer.set_child(Some(&audio_toggle_btn));

        let close_sep = Separator::new(Orientation::Vertical);
        close_sep.add_css_class("neon-shot-sep");
        close_sep.set_valign(Align::Center);

        let cancel_btn = Button::new();
        cancel_btn.add_css_class("neon-shot-close-btn");
        cancel_btn.set_size_request(30, 30);
        cancel_btn.set_hexpand(false);
        cancel_btn.set_vexpand(false);
        cancel_btn.set_halign(Align::Center);
        cancel_btn.set_valign(Align::Center);
        cancel_btn.set_tooltip_text(Some("Cancel (Esc)"));
        let close_ic = ShotVectorIcon::new(ShotIconKind::Close, 13);
        close_ic.widget().set_hexpand(true);
        close_ic.widget().set_vexpand(true);
        cancel_btn.set_child(Some(close_ic.widget()));

        mode_row.append(mode_indicator.widget());
        mode_row.append(&audio_revealer);
        mode_row.append(&close_sep);
        mode_row.append(&cancel_btn);

        // Middle row: True 1:1 Concentric Circular Shutter Button + Photo/Video M3 Spring Switcher
        let action_row = GtkBox::new(Orientation::Horizontal, 16);
        action_row.set_halign(Align::Center);
        action_row.set_valign(Align::Center);

        let shutter_btn = Button::new();
        shutter_btn.add_css_class("neon-shot-shutter");
        shutter_btn.set_size_request(52, 52);
        shutter_btn.set_hexpand(false);
        shutter_btn.set_vexpand(false);
        shutter_btn.set_halign(Align::Center);
        shutter_btn.set_valign(Align::Center);
        shutter_btn.set_tooltip_text(Some("Take Screenshot (Enter)"));

        let shutter_disc = GtkBox::new(Orientation::Horizontal, 0);
        shutter_disc.add_css_class("neon-shot-shutter-disc");
        shutter_disc.set_size_request(42, 42);
        shutter_disc.set_hexpand(false);
        shutter_disc.set_vexpand(false);
        shutter_disc.set_halign(Align::Center);
        shutter_disc.set_valign(Align::Center);

        let shutter_icon = ShotVectorIcon::new(ShotIconKind::Camera, 19);
        shutter_icon.widget().set_hexpand(true);
        shutter_icon.widget().set_vexpand(true);
        shutter_disc.append(shutter_icon.widget());
        shutter_btn.set_child(Some(&shutter_disc));

        let kind_photo_btn = make_kind_btn(ShotIconKind::Camera, "Screenshot");
        kind_photo_btn.add_css_class("active");
        let kind_video_btn = make_kind_btn(ShotIconKind::Video, "Record");
        let kind_indicator = M3TabIndicator::new(
            "neon-shot-kind-track",
            vec![kind_photo_btn.clone(), kind_video_btn.clone()],
            TabIndicatorStyle::KindMorph,
            Rc::clone(&last_snapshot),
        );

        let stop_rec_btn = Button::with_label("■  Stop Recording");
        stop_rec_btn.add_css_class("neon-shot-stop-btn");
        stop_rec_btn.set_visible(false);

        action_row.append(&shutter_btn);
        action_row.append(kind_indicator.widget());
        action_row.append(&stop_rec_btn);

        let hint_label = Label::new(Some(
            "Drag to select or resize · Enter to capture · Esc to cancel",
        ));
        hint_label.add_css_class("neon-qs-muted");
        hint_label.add_css_class("neon-shot-hint");
        hint_label.set_halign(Align::Center);

        toolbar.append(&mode_row);
        toolbar.append(&action_row);
        toolbar.append(&hint_label);
        bar_surface.append(&toolbar);
        bar_window.set_child(Some(&bar_surface));

        window.set_visible(false);
        bar_window.set_visible(false);

        let shot = Self {
            window,
            bar_window,
            toolbar,
            anim_gen: Rc::new(Cell::new(0)),
            drawing_area,
            state,
            mode_sel_btn,
            mode_scr_btn,
            mode_win_btn,
            mode_indicator,
            kind_photo_btn,
            kind_video_btn,
            kind_indicator,
            audio_revealer,
            audio_toggle_btn,
            shutter_btn,
            shutter_icon,
            stop_rec_btn,
            hint_label,
            last_snapshot,
            recording,
            notif_store,
            ipc,
        };

        // Wire Selection / Screen / Window mode buttons
        {
            let this = shot.clone();
            shot.mode_sel_btn
                .connect_clicked(move |_| this.set_mode(CaptureMode::Selection));
        }
        {
            let this = shot.clone();
            shot.mode_scr_btn
                .connect_clicked(move |_| this.set_mode(CaptureMode::Screen));
        }
        {
            let this = shot.clone();
            shot.mode_win_btn
                .connect_clicked(move |_| this.set_mode(CaptureMode::Window));
        }

        // Wire Photo / Video capture kind switch
        {
            let this = shot.clone();
            shot.kind_photo_btn
                .connect_clicked(move |_| this.set_kind(CaptureKind::Screenshot));
        }
        {
            let this = shot.clone();
            shot.kind_video_btn
                .connect_clicked(move |_| this.set_kind(CaptureKind::Record));
        }

        // Wire Audio recording toggle
        {
            let this = shot.clone();
            shot.audio_toggle_btn.connect_clicked(move |_| {
                let next = {
                    let mut s = this.state.borrow_mut();
                    s.record_audio = !s.record_audio;
                    s.record_audio
                };
                if next {
                    this.audio_toggle_btn.add_css_class("active");
                } else {
                    this.audio_toggle_btn.remove_css_class("active");
                }
            });
        }

        {
            let this = shot.clone();
            cancel_btn.connect_clicked(move |_| this.close());
        }
        {
            let this = shot.clone();
            shot.shutter_btn.connect_clicked(move |_| this.execute_capture());
        }
        {
            let this = shot.clone();
            shot.stop_rec_btn.connect_clicked(move |_| {
                this.stop_recording();
                this.close();
            });
        }

        // Keyboard shortcuts: Esc cancels, Enter/Space captures or records (on both canvas & toolbar)
        for target_win in [&shot.window, &shot.bar_window] {
            let key_ctrl = EventControllerKey::new();
            let this = shot.clone();
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    this.close();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Return || key == gdk::Key::space {
                    this.execute_capture();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            target_win.add_controller(key_ctrl);
        }

        shot
    }

    pub fn update_snapshot(&self, snap: &DesktopSnapshot) {
        *self.last_snapshot.borrow_mut() = Some(snap.clone());
        if self.bar_window.is_visible() {
            self.mode_indicator.canvas.queue_draw();
            self.kind_indicator.canvas.queue_draw();
        }
    }

    pub fn open(&self) {
        if let Some(snap) = self.last_snapshot.borrow().as_ref() {
            if let Some(out) = snap.outputs.iter().find(|o| o.primary).or(snap.outputs.first()) {
                let w = out.width as f64;
                let h = out.height as f64;
                let mut s = self.state.borrow_mut();
                s.x0 = w * 0.20;
                s.y0 = h * 0.18;
                s.x1 = w * 0.80;
                s.y1 = h * 0.72;
            }
            let focused_id = snap
                .windows
                .iter()
                .find(|w| w.focused && !w.minimized)
                .or_else(|| snap.windows.iter().find(|w| !w.minimized))
                .map(|w| w.id);
            self.state.borrow_mut().selected_window_id = focused_id;
        }

        let is_rec = self.recording.borrow().is_some();
        self.stop_rec_btn.set_visible(is_rec);

        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.toolbar.remove_css_class("shot-open");
        self.toolbar.remove_css_class("shot-closing");
        self.toolbar.add_css_class("shot-closed");

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        self.window.set_visible(true);
        self.window.present();
        self.bar_window.set_default_size(-1, -1);
        self.bar_window.queue_resize();
        self.bar_window.set_visible(true);
        self.bar_window.present();
        self.drawing_area.queue_draw();

        let gen_c = Rc::clone(&self.anim_gen);
        let mode_ind = self.mode_indicator.clone();
        let kind_ind = self.kind_indicator.clone();
        self.toolbar.add_tick_callback(move |w, _| {
            if gen_c.get() == epoch {
                w.remove_css_class("shot-closed");
                w.add_css_class("shot-open");
                mode_ind.snap_to_active();
                kind_ind.snap_to_active();
            }
            glib::ControlFlow::Break
        });
    }

    pub fn close(&self) {
        if !self.window.is_visible() && !self.bar_window.is_visible() {
            return;
        }
        let (motion_on, speed) = self
            .last_snapshot
            .borrow()
            .as_ref()
            .map(|s| {
                (
                    s.effects.enabled && !s.effects.reduced_motion,
                    s.effects.speed_scale.clamp(0.5, 2.5),
                )
            })
            .unwrap_or((true, 1.0));
        if !motion_on {
            self.close_immediate();
            return;
        }
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.toolbar.remove_css_class("shot-open");
        self.toolbar.add_css_class("shot-closing");

        let hide_ms = ((185.0 / speed).round() as u64).clamp(70, 400);
        let win = self.window.clone();
        let bar_win = self.bar_window.clone();
        let tb = self.toolbar.clone();
        let gen_c = Rc::clone(&self.anim_gen);
        glib::timeout_add_local_once(Duration::from_millis(hide_ms), move || {
            if gen_c.get() == epoch {
                tb.remove_css_class("shot-closing");
                tb.add_css_class("shot-closed");
                bar_win.set_visible(false);
                win.set_visible(false);
            }
        });
    }

    pub fn close_immediate(&self) {
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.toolbar.remove_css_class("shot-open");
        self.toolbar.remove_css_class("shot-closing");
        self.toolbar.add_css_class("shot-closed");
        self.bar_window.set_visible(false);
        self.window.set_visible(false);
    }

    /// Switches programmatically to Screen Record mode (used for verification).
    pub fn set_record_mode_for_test(&self) {
        self.set_kind(CaptureKind::Record);
    }

    /// Polls live recording state; returns `Some(elapsed_secs)` while `wf-recorder` is running.
    pub fn poll_recording_elapsed(&self) -> Option<u64> {
        let mut guard = self.recording.borrow_mut();
        let rec = guard.as_mut()?;
        match rec.child.try_wait() {
            Ok(Some(status)) => {
                let path = rec.path.clone();
                *guard = None;
                drop(guard);
                if status.success() && path.exists() {
                    self.notify_recording_saved(&path);
                } else {
                    warn!(?status, path = %path.display(), "wf-recorder exited early");
                }
                None
            }
            Ok(None) => Some(rec.started_at.elapsed().as_secs()),
            Err(_) => {
                *guard = None;
                None
            }
        }
    }

    /// Gracefully stops the active `wf-recorder` screen recording (`SIGINT`) so the MP4 container
    /// finalizes cleanly, then posts a desktop notification with the saved file path.
    pub fn stop_recording(&self) {
        let Some(mut rec) = self.recording.borrow_mut().take() else {
            return;
        };
        let pid = rec.child.id();
        info!(pid, path = %rec.path.display(), "Stopping NEON DE screen recording (SIGINT)");
        let _ = Command::new("kill")
            .args(["-INT", &pid.to_string()])
            .status();

        let path = rec.path.clone();
        let store = Arc::clone(&self.notif_store);
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = rec.child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            let _ = rec.child.kill();
            let _ = rec.child.wait();
            if path.exists() {
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Screencast.mp4");
                store.push(
                    0,
                    "NEON Screen Recorder".into(),
                    "camera-video-symbolic".into(),
                    "Screen Recording Saved".into(),
                    format!("{file_name}\n{}", path.display()),
                    NotificationUrgency::Normal,
                    5000,
                );
            }
        });
    }

    fn notify_recording_saved(&self, path: &PathBuf) {
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Screencast.mp4");
        self.notif_store.push(
            0,
            "NEON Screen Recorder".into(),
            "camera-video-symbolic".into(),
            "Screen Recording Saved".into(),
            format!("{file_name}\n{}", path.display()),
            NotificationUrgency::Normal,
            5000,
        );
    }

    fn set_mode(&self, mode: CaptureMode) {
        let prev = self.state.borrow().mode;
        self.state.borrow_mut().mode = mode;
        let idx = match mode {
            CaptureMode::Selection => 0,
            CaptureMode::Screen => 1,
            CaptureMode::Window => 2,
        };
        for (btn, target) in [
            (&self.mode_sel_btn, CaptureMode::Selection),
            (&self.mode_scr_btn, CaptureMode::Screen),
            (&self.mode_win_btn, CaptureMode::Window),
        ] {
            if mode == target {
                btn.add_css_class("active");
                if prev != mode {
                    trigger_m3_tab_pop(btn);
                }
            } else {
                btn.remove_css_class("active");
            }
        }
        self.mode_indicator.select(idx, 0.0);
        self.refresh_hint(prev != mode);
        self.drawing_area.queue_draw();
    }

    fn set_kind(&self, kind: CaptureKind) {
        let prev = self.state.borrow().kind;
        self.state.borrow_mut().kind = kind;
        let is_record = kind == CaptureKind::Record;
        let changed = prev != kind;
        if is_record {
            self.kind_photo_btn.remove_css_class("active");
            self.kind_video_btn.add_css_class("active");
            self.kind_video_btn.add_css_class("record");
            if changed {
                trigger_m3_tab_pop(&self.kind_video_btn);
            }
            self.shutter_btn.add_css_class("record");
            self.shutter_icon.set_kind(ShotIconKind::RecordDot);
            self.shutter_btn
                .set_tooltip_text(Some("Start Screen Recording (Enter)"));
            self.audio_revealer.set_reveal_child(true);
            self.kind_indicator.select(1, 1.0);
        } else {
            self.kind_video_btn.remove_css_class("active");
            self.kind_video_btn.remove_css_class("record");
            self.kind_photo_btn.add_css_class("active");
            if changed {
                trigger_m3_tab_pop(&self.kind_photo_btn);
            }
            self.shutter_btn.remove_css_class("record");
            self.shutter_icon.set_kind(ShotIconKind::Camera);
            self.shutter_btn
                .set_tooltip_text(Some("Take Screenshot (Enter)"));
            self.audio_revealer.set_reveal_child(false);
            self.kind_indicator.select(0, 0.0);
        }
        if changed {
            trigger_m3_shutter_morph(&self.shutter_btn);
        }
        self.refresh_hint(changed);
        self.drawing_area.queue_draw();
    }

    fn refresh_hint(&self, animate: bool) {
        let cur = *self.state.borrow();
        let text = match (cur.kind, cur.mode) {
            (CaptureKind::Screenshot, CaptureMode::Selection) => {
                "Drag corners to resize or move selection · Enter to capture · Esc to cancel"
            }
            (CaptureKind::Screenshot, CaptureMode::Screen) => {
                "Captures entire screen · Enter to capture · Esc to cancel"
            }
            (CaptureKind::Screenshot, CaptureMode::Window) => {
                "Click any window to select it · Enter to capture · Esc to cancel"
            }
            (CaptureKind::Record, CaptureMode::Selection) => {
                "Select region to record MP4 · Enter to start · Stop from Top Bar"
            }
            (CaptureKind::Record, CaptureMode::Screen) => {
                "Records full screen to ~/Videos/Screencasts · Enter to start"
            }
            (CaptureKind::Record, CaptureMode::Window) => {
                "Click any window to record its area · Enter to start"
            }
        };
        if animate {
            self.hint_label.add_css_class("hint-swap");
            self.hint_label.set_text(text);
            self.hint_label.add_tick_callback(|lbl, _| {
                lbl.remove_css_class("hint-swap");
                glib::ControlFlow::Break
            });
        } else {
            self.hint_label.set_text(text);
        }
    }

    fn current_region(&self) -> Option<[i32; 4]> {
        let cur = *self.state.borrow();
        match cur.mode {
            CaptureMode::Screen => None,
            CaptureMode::Selection => {
                let (x, y, w, h) = cur.rect();
                Some([
                    x.round() as i32,
                    y.round() as i32,
                    w.round() as i32,
                    h.round() as i32,
                ])
            }
            CaptureMode::Window => {
                selected_window_rect(&self.last_snapshot, cur.selected_window_id).map(
                    |(x, y, w, h, _)| {
                        [
                            x.round() as i32,
                            y.round() as i32,
                            w.round() as i32,
                            h.round() as i32,
                        ]
                    },
                )
            }
        }
    }

    fn execute_capture(&self) {
        let cur = *self.state.borrow();
        let region = self.current_region();

        // Hide the overlay immediately before screenshot or starting video recording so UI never leaks in.
        self.close_immediate();

        match cur.kind {
            CaptureKind::Screenshot => {
                let ipc = self.ipc.clone();
                glib::timeout_add_local_once(Duration::from_millis(90), move || {
                    ipc.send(IpcRequest::TakeScreenshot { path: None, region });
                });
            }
            CaptureKind::Record => {
                // If already recording, stop first before starting a new clip
                if self.recording.borrow().is_some() {
                    self.stop_recording();
                }
                let this = self.clone();
                let record_audio = cur.record_audio;
                glib::timeout_add_local_once(Duration::from_millis(120), move || {
                    this.start_recording(region, record_audio);
                });
            }
        }
    }

    fn start_recording(&self, region: Option<[i32; 4]>, record_audio: bool) {
        let (out_w, out_h) = self
            .last_snapshot
            .borrow()
            .as_ref()
            .and_then(|s| s.outputs.iter().find(|o| o.primary).or(s.outputs.first()))
            .map(|o| (o.width.max(320), o.height.max(240)))
            .unwrap_or((1920, 1080));

        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let dir = home.join("Videos").join("Screencasts");
        let _ = fs::create_dir_all(&dir);

        let stamp = glib::DateTime::now_local()
            .and_then(|dt| dt.format("%Y-%m-%d-%H-%M-%S"))
            .map(|s| s.to_string())
            .unwrap_or_else(|_| "recording".to_string());
        let path = dir.join(format!("Screencast-{stamp}.mp4"));

        let mut cmd = Command::new("wf-recorder");
        cmd.arg("-f")
            .arg(&path)
            .args(["-c", "libx264", "-p", "preset=veryfast", "-p", "crf=23", "-x", "yuv420p"]);

        if let Some([rx, ry, rw, rh]) = region {
            let cx = rx.clamp(0, out_w - 2);
            let cy = ry.clamp(0, out_h - 2);
            // Force even width & height >= 2 so yuv420p / H.264 never fails on odd dimensions.
            let cw = ((rw.min(out_w - cx)) & !1).max(2);
            let ch = ((rh.min(out_h - cy)) & !1).max(2);
            cmd.args(["-g", &format!("{cx},{cy} {cw}x{ch}")]);
        }

        if record_audio {
            cmd.arg("-a");
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        match cmd.spawn() {
            Ok(child) => {
                info!(pid = child.id(), path = %path.display(), "Started NEON DE screen recording");
                *self.recording.borrow_mut() = Some(ActiveRecording {
                    child,
                    path,
                    started_at: Instant::now(),
                });
            }
            Err(err) => {
                warn!(%err, "Failed to launch wf-recorder");
                self.notif_store.push(
                    0,
                    "NEON Screen Recorder".into(),
                    "dialog-error-symbolic".into(),
                    "Screen Recording Failed".into(),
                    format!("Could not start wf-recorder: {err}"),
                    NotificationUrgency::Critical,
                    5000,
                );
            }
        }
    }
}

/// Material Design 3 Expressive tactile micro-spring pop when activating a segmented tab.
fn trigger_m3_tab_pop(btn: &Button) {
    btn.add_css_class("tab-pop");
    btn.add_tick_callback(|w, _| {
        w.remove_css_class("tab-pop");
        glib::ControlFlow::Break
    });
}

/// Material Design 3 Expressive spatial bounce morph when switching Screenshot ↔ Record shutter.
fn trigger_m3_shutter_morph(btn: &Button) {
    btn.add_css_class("shutter-morph");
    btn.add_tick_callback(|w, _| {
        w.remove_css_class("shutter-morph");
        glib::ControlFlow::Break
    });
}

fn make_mode_btn(icon_kind: ShotIconKind, label: &str) -> Button {
    let btn = Button::new();
    btn.add_css_class("neon-shot-mode-btn");
    btn.set_valign(Align::Center);
    let row = GtkBox::new(Orientation::Horizontal, 6);
    row.set_valign(Align::Center);
    let icon = ShotVectorIcon::new(icon_kind, 14);
    let lbl = Label::new(Some(label));
    row.append(icon.widget());
    row.append(&lbl);
    btn.set_child(Some(&row));
    btn
}

fn make_kind_btn(icon_kind: ShotIconKind, label: &str) -> Button {
    let btn = Button::new();
    btn.add_css_class("neon-shot-kind-btn");
    btn.set_valign(Align::Center);
    let row = GtkBox::new(Orientation::Horizontal, 6);
    row.set_valign(Align::Center);
    let icon = ShotVectorIcon::new(icon_kind, 14);
    let lbl = Label::new(Some(label));
    row.append(icon.widget());
    row.append(&lbl);
    btn.set_child(Some(&row));
    btn
}

fn active_workspace_windows(snap: &DesktopSnapshot) -> Vec<&WindowInfo> {
    let active_ws = snap
        .workspaces
        .iter()
        .find(|ws| ws.active)
        .or_else(|| snap.workspaces.get(snap.active_workspace_index));
    let active_ws_info: Option<(u64, HashSet<u64>)> =
        active_ws.map(|ws| (ws.id, ws.window_ids.iter().copied().collect()));
    snap.windows
        .iter()
        .filter(|w| {
            !w.minimized
                && w.width > 0
                && w.height > 0
                && active_ws_info.as_ref().is_none_or(|(ws_id, ws_win_ids)| {
                    w.workspace_id == *ws_id || ws_win_ids.contains(&w.id)
                })
        })
        .collect()
}

fn pick_window_at(snap_ref: &Rc<RefCell<Option<DesktopSnapshot>>>, x: f64, y: f64) -> Option<u64> {
    let guard = snap_ref.borrow();
    let snap = guard.as_ref()?;
    let wins = active_workspace_windows(snap);
    // Prefer focused window if pointer is inside it, else first matching window
    wins.iter()
        .find(|w| {
            w.focused
                && x >= w.x as f64
                && x <= (w.x + w.width) as f64
                && y >= w.y as f64
                && y <= (w.y + w.height) as f64
        })
        .or_else(|| {
            wins.iter().rev().find(|w| {
                x >= w.x as f64
                    && x <= (w.x + w.width) as f64
                    && y >= w.y as f64
                    && y <= (w.y + w.height) as f64
            })
        })
        .map(|w| w.id)
}

fn selected_window_rect(
    snap_ref: &Rc<RefCell<Option<DesktopSnapshot>>>,
    selected_id: Option<u64>,
) -> Option<(f64, f64, f64, f64, String)> {
    let guard = snap_ref.borrow();
    let snap = guard.as_ref()?;
    let wins = active_workspace_windows(snap);
    let win = selected_id
        .and_then(|id| wins.iter().copied().find(|w| w.id == id))
        .or_else(|| wins.iter().copied().find(|w| w.focused))
        .or_else(|| wins.first().copied())?;
    let title = win
        .title
        .as_deref()
        .or(win.app_id.as_deref())
        .unwrap_or("Window")
        .to_string();
    Some((
        win.x as f64,
        win.y as f64,
        win.width as f64,
        win.height as f64,
        title,
    ))
}

fn rounded_rect_path(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(
        x + r,
        y + h - r,
        r,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::PI,
        std::f64::consts::PI * 1.5,
    );
    cr.close_path();
}

fn draw_pill_badge(
    cr: &gtk4::cairo::Context,
    x: f64,
    y: f64,
    text: &str,
    is_record: bool,
    is_light: bool,
) {
    cr.set_font_size(12.5);
    let text_w = cr
        .text_extents(text)
        .map(|e| e.width())
        .unwrap_or(text.len() as f64 * 7.2);
    let dot_pad = if is_record { 16.0 } else { 0.0 };
    let pw = (text_w + 24.0 + dot_pad).max(88.0);
    let ph = 26.0;

    rounded_rect_path(cr, x, y, pw, ph, 13.0);
    if is_record {
        cr.set_source_rgba(0.18, 0.06, 0.09, 0.84);
    } else if is_light {
        cr.set_source_rgba(0.96, 0.97, 1.0, 0.84);
    } else {
        cr.set_source_rgba(0.09, 0.13, 0.20, 0.76);
    }
    let _ = cr.fill_preserve();

    if is_record {
        cr.set_source_rgba(0.98, 0.36, 0.36, 0.72);
    } else if is_light {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.88);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.28);
    }
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    if is_record {
        cr.arc(x + 14.0, y + 13.0, 4.5, 0.0, TAU);
        cr.set_source_rgba(0.98, 0.28, 0.28, 1.0);
        let _ = cr.fill();
    }

    if is_light && !is_record {
        cr.set_source_rgba(0.04, 0.07, 0.13, 0.94);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
    }
    cr.move_to(x + 12.0 + dot_pad, y + 17.5);
    let _ = cr.show_text(text);
}

#[allow(clippy::too_many_arguments)]
fn draw_cutout_mask(
    cr: &gtk4::cairo::Context,
    wf: f64,
    hf: f64,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    show_handles: bool,
    is_record: bool,
    is_light: bool,
    badge_text: &str,
) {
    // Dim everything OUTSIDE the selection rectangle
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.54);
    cr.rectangle(0.0, 0.0, wf, ry.max(0.0));
    cr.rectangle(0.0, ry + rh, wf, (hf - (ry + rh)).max(0.0));
    cr.rectangle(0.0, ry, rx.max(0.0), rh);
    cr.rectangle(rx + rw, ry, (wf - (rx + rw)).max(0.0), rh);
    let _ = cr.fill();

    // Crisp selection rectangle border with subtle contrast halo so edges read clearly on light windows
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
    cr.set_line_width(3.2);
    cr.rectangle(rx, ry, rw, rh);
    let _ = cr.stroke();

    if is_record {
        cr.set_source_rgba(0.97, 0.34, 0.34, 0.96);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
    }
    cr.set_line_width(1.6);
    cr.rectangle(rx, ry, rw, rh);
    let _ = cr.stroke();

    // Circular corner & midpoint handles
    if show_handles {
        let handles = [
            (rx, ry, 5.5),
            (rx + rw, ry, 5.5),
            (rx, ry + rh, 5.5),
            (rx + rw, ry + rh, 5.5),
            (rx + rw * 0.5, ry, 3.8),
            (rx + rw * 0.5, ry + rh, 3.8),
            (rx, ry + rh * 0.5, 3.8),
            (rx + rw, ry + rh * 0.5, 3.8),
        ];
        for (hx, hy, rad) in handles {
            cr.new_sub_path();
            cr.arc(hx, hy, rad, 0.0, TAU);
            if is_record {
                cr.set_source_rgba(0.98, 0.35, 0.35, 1.0);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            }
            let _ = cr.fill_preserve();
            cr.set_source_rgba(0.06, 0.08, 0.12, 0.65);
            cr.set_line_width(1.15);
            let _ = cr.stroke();
        }
    }

    let bx = (rx + 10.0).clamp(10.0, (wf - 180.0).max(10.0));
    let by = if ry > 38.0 { ry - 34.0 } else { ry + 12.0 };
    draw_pill_badge(cr, bx, by, badge_text, is_record, is_light);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_icons_and_circular_buttons_are_properly_round() {
        for kind in [
            ShotIconKind::Selection,
            ShotIconKind::Screen,
            ShotIconKind::Window,
            ShotIconKind::Audio,
            ShotIconKind::Close,
            ShotIconKind::Camera,
            ShotIconKind::Video,
            ShotIconKind::RecordDot,
        ] {
            let surf = render_shot_icon_supersampled(kind, 18, 18, 1, (1.0, 1.0, 1.0, 1.0))
                .expect("supersampled shot icon renders");
            assert_eq!(surf.width(), 18);
            assert_eq!(surf.height(), 18);
        }

        let css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo::default(),
            &neon_ipc::EffectsInfo::default(),
        );
        let close_idx = css
            .find("button.neon-shot-close-btn {")
            .expect("close button CSS exists");
        let close_block = &css[close_idx..close_idx + 280];
        assert!(close_block.contains("border-radius: 999px;"));
        assert!(close_block.contains("min-width: 30px;"));
        assert!(close_block.contains("min-height: 30px;"));

        let shutter_idx = css
            .find("button.neon-shot-shutter {")
            .expect("shutter button CSS exists");
        let shutter_block = &css[shutter_idx..shutter_idx + 260];
        assert!(shutter_block.contains("border-radius: 999px;"));
        assert!(shutter_block.contains("min-width: 52px;"));
        assert!(shutter_block.contains("min-height: 52px;"));
    }

    #[test]
    fn m3_expressive_tab_spring_stretches_overshoots_and_settles_cleanly() {
        let mut sp = M3TabSpring::new();
        sp.snap(0.0, 96.0, 0.0);
        sp.retarget(200.0, 88.0, 1.0);

        let mut max_width = 0.0_f64;
        let mut max_right = 0.0_f64;
        let mut settled = false;
        for _ in 0..180 {
            let active = sp.step(1.0 / 60.0);
            max_width = max_width.max(sp.right.value - sp.left.value);
            max_right = max_right.max(sp.right.value);
            if !active {
                settled = true;
                break;
            }
        }
        assert!(settled, "M3 Expressive spring should settle smoothly");
        // Elastic trailing edge causes pill to stretch wider than rest width in flight.
        assert!(max_width > 105.0, "expected elastic stretch, got {max_width}");
        // Leading edge overshoots target right (288.0) slightly like M3 Fast Spatial spring.
        assert!(max_right > 289.0, "expected organic M3 overshoot, got {max_right}");
        assert!((sp.left.value - 200.0).abs() < 0.5);
        assert!((sp.right.value - 288.0).abs() < 0.5);
        assert!((sp.color_t.value - 1.0).abs() < 0.02);
    }
}
