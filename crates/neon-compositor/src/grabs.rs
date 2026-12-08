//! Interactive floating window move and resize pointer grabs.

use bitflags::bitflags;
use neon_window_manager::{geometry::Rect as WmRect, tiling::TilingDivider};
use neon_workspaces::WorkspaceId;
use smithay::{
    desktop::Window,
    input::pointer::{
        AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, GestureHoldBeginEvent,
        GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
        GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
        GestureSwipeUpdateEvent, GrabStartData as PointerGrabStartData, MotionEvent, PointerGrab,
        PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel,
    utils::{Logical, Point, Rectangle, Size},
    wayland::{compositor::with_states, shell::xdg::SurfaceCachedState},
};

use crate::{
    state::NeonState,
    wayland::seat::FocusTarget,
    window::{from_wm_point, to_wm_point, to_wm_size, window_id},
};

/// Clamps an interactive move origin so the window stays completely inside `bounds`.
pub fn clamp_move_location(
    loc: Point<i32, Logical>,
    win_size: Size<i32, Logical>,
    bounds: WmRect,
) -> Point<i32, Logical> {
    from_wm_point(bounds.clamp_origin(to_wm_point(loc), to_wm_size(win_size)))
}

/// Computes an interactive resize rectangle clamped against all four edges of `bounds` while
/// honoring the client's `min_size` (so shrinking from the LEFT/TOP edge past `min_size` never
/// shoves the window past its opposite anchor edge or off-screen).
pub fn compute_clamped_resize(
    initial_rect: Rectangle<i32, Logical>,
    edges: ResizeEdge,
    delta: Point<f64, Logical>,
    min_size: Size<i32, Logical>,
    bounds: WmRect,
) -> Rectangle<i32, Logical> {
    let b_left = bounds.loc.x;
    let b_top = bounds.loc.y;
    let b_right = bounds.loc.x + bounds.size.w.max(160);
    let b_bottom = bounds.loc.y + bounds.size.h.max(100);

    let min_w = min_size.w.max(160).min((b_right - b_left).max(160));
    let min_h = min_size.h.max(100).min((b_bottom - b_top).max(100));

    let mut new_x = initial_rect.loc.x;
    let mut new_y = initial_rect.loc.y;
    let mut new_w = initial_rect.size.w;
    let mut new_h = initial_rect.size.h;

    if edges.contains(ResizeEdge::RIGHT) {
        let max_w = (b_right - initial_rect.loc.x).max(min_w);
        new_w = ((initial_rect.size.w as f64 + delta.x).round() as i32).clamp(min_w, max_w);
    } else if edges.contains(ResizeEdge::LEFT) {
        let right_edge = (initial_rect.loc.x + initial_rect.size.w).min(b_right);
        let raw_x = (initial_rect.loc.x as f64 + delta.x).round() as i32;
        let max_x = (right_edge - min_w).max(b_left);
        new_x = raw_x.clamp(b_left, max_x);
        new_w = (right_edge - new_x).max(min_w);
    }

    if edges.contains(ResizeEdge::BOTTOM) {
        let max_h = (b_bottom - initial_rect.loc.y).max(min_h);
        new_h = ((initial_rect.size.h as f64 + delta.y).round() as i32).clamp(min_h, max_h);
    } else if edges.contains(ResizeEdge::TOP) {
        let bottom_edge = (initial_rect.loc.y + initial_rect.size.h).min(b_bottom);
        let raw_y = (initial_rect.loc.y as f64 + delta.y).round() as i32;
        let max_y = (bottom_edge - min_h).max(b_top);
        new_y = raw_y.clamp(b_top, max_y);
        new_h = (bottom_edge - new_y).max(min_h);
    }

    Rectangle::new((new_x, new_y).into(), (new_w.max(min_w), new_h.max(min_h)).into())
}

fn surface_min_size(window: &Window) -> Size<i32, Logical> {
    if let Some(toplevel) = window.toplevel() {
        return with_states(toplevel.wl_surface(), |states| {
            let mut cached = states.cached_state.get::<SurfaceCachedState>();
            let min = cached.current().min_size;
            (min.w.max(0), min.h.max(0)).into()
        });
    }
    if let Some(x11) = window.x11_surface()
        && let Some(min) = x11.min_size()
    {
        return (min.w.max(0), min.h.max(0)).into();
    }
    (0, 0).into()
}

/// Interactive floating & tiled window move grab.
pub struct MoveSurfaceGrab {
    pub start_data: PointerGrabStartData<NeonState>,
    pub window: Window,
    pub initial_window_location: Point<i32, Logical>,
    /// When dragging from a maximized/snapped titlebar, defer transitioning back to floating
    /// until pointer motion exceeds a small drag threshold so double-clicking to unmaximize
    /// plays the full smooth Material 3 restore animation cleanly.
    pub pending_unmaximize: bool,
    /// When grabbing a tiled window's titlebar, wait for a small drag deadzone (`>= 6 px`)
    /// before detaching visually so normal clicks & double-clicks never jitter the tile.
    pub pending_tile_drag: bool,
    /// Tracks whether `commit_drag_snap` already ran on button release so aborted grabs
    /// safely snap tiled windows back into their layout slot.
    pub committed: bool,
}

impl PointerGrab<NeonState> for MoveSurfaceGrab {
    fn motion(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        _focus: Option<(FocusTarget, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);

        let mut delta = event.location - self.start_data.location;
        if self.pending_tile_drag {
            if delta.x.hypot(delta.y) < 6.0 {
                return;
            }
            self.pending_tile_drag = false;
            data.cursor_status = CursorImageStatus::Named(CursorIcon::Grabbing);
        }
        if self.pending_unmaximize {
            if delta.x.hypot(delta.y) < 6.0 {
                return;
            }
            self.pending_unmaximize = false;
            if let Some(id) = window_id(&self.window) {
                let old_loc = self.initial_window_location;
                let old_size = self.window.geometry().size;
                let work_area = data.effective_work_area_for(id);
                if let Some(update) = data.wm.set_floating(id, work_area) {
                    if let Some(x11) = self.window.x11_surface() {
                        let _ = x11.set_maximized(false);
                        let _ = x11.set_fullscreen(false);
                        if let (Some(loc), Some(sz)) =
                            (update.target_location, update.configure_size)
                        {
                            let _ = x11.configure(Rectangle::new(
                                crate::window::from_wm_point(loc),
                                crate::window::from_wm_size(sz),
                            ));
                        }
                    }
                    data.apply_layout_update(&update);
                    if old_size.w > 0 {
                        let new_w = update
                            .configure_size
                            .map(|s| s.w)
                            .unwrap_or(old_size.w)
                            .max(200);
                        let new_h = update
                            .configure_size
                            .map(|s| s.h)
                            .unwrap_or(old_size.h)
                            .max(120);
                        let ratio_x = ((event.location.x - old_loc.x as f64) / old_size.w as f64)
                            .clamp(0.12, 0.88);
                        let raw_x = (event.location.x - new_w as f64 * ratio_x).round() as i32;
                        let raw_y = (event.location.y - 16.0).round() as i32;
                        let drag_bounds = data.drag_bounds_for(id);
                        let adjusted = clamp_move_location(
                            (raw_x, raw_y).into(),
                            (new_w, new_h).into(),
                            drag_bounds,
                        );
                        data.space.map_element(self.window.clone(), adjusted, true);
                        data.wm.set_floating_location(id, to_wm_point(adjusted));
                        if let Some(x11) = self.window.x11_surface() {
                            let mut g = x11.geometry();
                            g.loc = adjusted;
                            let _ = x11.configure(g);
                        }
                        self.initial_window_location = adjusted;
                    } else if let Some(loc) = data.space.element_location(&self.window) {
                        self.initial_window_location = loc;
                    }
                    self.start_data.location = event.location;
                    delta = (0.0, 0.0).into();
                }
            }
        }

        let new_location = self.initial_window_location.to_f64() + delta;
        let mut rounded: Point<i32, Logical> = new_location.to_i32_round();
        // Keep floating windows strictly inside the work area / display bounds while dragging
        // (edge-snap still reads `event.location` directly so snapping at screen edges is unaffected).
        if let Some(id) = window_id(&self.window) {
            let is_tiled = data
                .wm
                .get(id)
                .map(|w| w.mode.is_tiled())
                .unwrap_or(false);
            let drag_bounds = data.drag_bounds_for(id);
            if !is_tiled {
                let win_size = {
                    let wm_sz = data
                        .wm
                        .get(id)
                        .map(|w| w.current_geometry.size)
                        .filter(|s| !s.is_empty());
                    let geo_sz = self.window.geometry().size;
                    if let Some(sz) = wm_sz {
                        (sz.w, sz.h).into()
                    } else {
                        geo_sz
                    }
                };
                rounded = clamp_move_location(rounded, win_size, drag_bounds);
                data.wm.set_floating_location(id, to_wm_point(rounded));
            } else if rounded.y < drag_bounds.loc.y {
                rounded.y = drag_bounds.loc.y;
            }
            data.update_drag_snap(id, event.location);
        }
        data.space.map_element(self.window.clone(), rounded, true);
        if let Some(x11) = self.window.x11_surface() {
            let mut geo = x11.geometry();
            geo.loc = rounded;
            let _ = x11.configure(geo);
        }
        data.needs_redraw = true;
    }

    fn relative_motion(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        focus: Option<(FocusTarget, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);

        if !handle.current_pressed().contains(&self.start_data.button) {
            self.committed = true;
            if let Some(id) = window_id(&self.window) {
                if !self.pending_tile_drag {
                    data.commit_drag_snap(id);
                } else {
                    data.drag_snap.clear();
                }
            }
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut NeonState, handle: &mut PointerInnerHandle<'_, NeonState>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<NeonState> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut NeonState) {
        if data.drag_snap.is_active() {
            data.drag_snap.clear();
        }
        // If a tiled window grab was cancelled without committing (e.g. Escape/focus change),
        // snap it right back to its tile so it can never remain stranded off-grid.
        if !self.committed
            && !self.pending_tile_drag
            && let Some(id) = window_id(&self.window)
            && let Some(ws_id) = data
                .wm
                .get(id)
                .filter(|w| w.mode.is_tiled())
                .map(|w| w.workspace_id)
        {
            data.relayout_auto_tiling_for_workspace(ws_id);
        }
        data.cursor_status = CursorImageStatus::Named(CursorIcon::Default);
        data.needs_redraw = true;
    }
}

bitflags! {
    /// Edge bitflags for interactive floating window resizing.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ResizeEdge: u32 {
        const TOP    = 0b0001;
        const BOTTOM = 0b0010;
        const LEFT   = 0b0100;
        const RIGHT  = 0b1000;
        const TOP_LEFT     = Self::TOP.bits() | Self::LEFT.bits();
        const BOTTOM_LEFT  = Self::BOTTOM.bits() | Self::LEFT.bits();
        const TOP_RIGHT    = Self::TOP.bits() | Self::RIGHT.bits();
        const BOTTOM_RIGHT = Self::BOTTOM.bits() | Self::RIGHT.bits();
    }
}

impl From<xdg_toplevel::ResizeEdge> for ResizeEdge {
    fn from(edge: xdg_toplevel::ResizeEdge) -> Self {
        match edge {
            xdg_toplevel::ResizeEdge::Top => Self::TOP,
            xdg_toplevel::ResizeEdge::Bottom => Self::BOTTOM,
            xdg_toplevel::ResizeEdge::Left => Self::LEFT,
            xdg_toplevel::ResizeEdge::Right => Self::RIGHT,
            xdg_toplevel::ResizeEdge::TopLeft => Self::TOP_LEFT,
            xdg_toplevel::ResizeEdge::BottomLeft => Self::BOTTOM_LEFT,
            xdg_toplevel::ResizeEdge::TopRight => Self::TOP_RIGHT,
            xdg_toplevel::ResizeEdge::BottomRight => Self::BOTTOM_RIGHT,
            _ => Self::BOTTOM_RIGHT,
        }
    }
}

/// Interactive floating window resize grab.
pub struct ResizeSurfaceGrab {
    start_data: PointerGrabStartData<NeonState>,
    window: Window,
    edges: ResizeEdge,
    initial_rect: Rectangle<i32, Logical>,
    last_window_size: Size<i32, Logical>,
}

impl ResizeSurfaceGrab {
    pub fn start(
        start_data: PointerGrabStartData<NeonState>,
        window: Window,
        edges: ResizeEdge,
        initial_rect: Rectangle<i32, Logical>,
    ) -> Self {
        Self {
            start_data,
            window,
            edges,
            initial_rect,
            last_window_size: initial_rect.size,
        }
    }
}

impl PointerGrab<NeonState> for ResizeSurfaceGrab {
    fn motion(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        _focus: Option<(FocusTarget, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);

        let delta = event.location - self.start_data.location;
        let bounds = window_id(&self.window)
            .map(|id| data.drag_bounds_for(id))
            .unwrap_or_else(|| data.work_area());
        let min_sz = surface_min_size(&self.window);
        let target_rect =
            compute_clamped_resize(self.initial_rect, self.edges, delta, min_sz, bounds);
        let new_x = target_rect.loc.x;
        let new_y = target_rect.loc.y;
        let clamped_size = target_rect.size;
        self.last_window_size = clamped_size;

        if self.edges.intersects(ResizeEdge::LEFT | ResizeEdge::TOP) {
            data.space
                .map_element(self.window.clone(), (new_x, new_y), true);
            if let Some(id) = window_id(&self.window) {
                data.wm
                    .set_floating_location(id, to_wm_point((new_x, new_y).into()));
            }
        }

        if let Some(toplevel) = self.window.toplevel() {
            toplevel.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Resizing);
                state.size = Some(clamped_size);
            });
            toplevel.send_pending_configure();
        } else if let Some(x11) = self.window.x11_surface() {
            let _ = x11.configure(target_rect);
            if let Some(id) = window_id(&self.window) {
                let eff_wa = data.effective_work_area_for(id);
                data.wm
                    .update_committed_size(id, to_wm_size(clamped_size), eff_wa);
                data.wm
                    .set_floating_location(id, to_wm_point((new_x, new_y).into()));
            }
        }
        data.needs_redraw = true;
    }

    fn relative_motion(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        focus: Option<(FocusTarget, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);

        if !handle.current_pressed().contains(&self.start_data.button) {
            handle.unset_grab(self, data, event.serial, event.time, true);
            if let Some(toplevel) = self.window.toplevel() {
                toplevel.with_pending_state(|state| {
                    state.states.unset(xdg_toplevel::State::Resizing);
                    state.size = Some(self.last_window_size);
                });
                toplevel.send_pending_configure();
            }
        }
    }

    fn axis(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut NeonState, handle: &mut PointerInnerHandle<'_, NeonState>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<NeonState> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut NeonState) {
        if data.drag_snap.is_active() {
            data.drag_snap.clear();
        }
        data.cursor_status = CursorImageStatus::Named(CursorIcon::Default);
        data.needs_redraw = true;
    }
}

/// Live 60 FPS interactive split-divider resize grab for Hyprland Auto-Tiling.
pub struct TileSplitResizeGrab {
    start_data: PointerGrabStartData<NeonState>,
    workspace_id: WorkspaceId,
    divider: TilingDivider,
    last_ratio_bps: i32,
}

impl TileSplitResizeGrab {
    pub fn start(
        start_data: PointerGrabStartData<NeonState>,
        workspace_id: WorkspaceId,
        divider: TilingDivider,
    ) -> Self {
        Self {
            start_data,
            workspace_id,
            last_ratio_bps: divider.ratio_bps,
            divider,
        }
    }
}

impl PointerGrab<NeonState> for TileSplitResizeGrab {
    fn motion(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        _focus: Option<(FocusTarget, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        let ratio = self
            .divider
            .ratio_for_point(event.location.x, event.location.y);
        let bps = (ratio * 10_000.0).round() as i32;
        if (bps - self.last_ratio_bps).abs() < 15 {
            return;
        }
        self.last_ratio_bps = bps;
        let work_area = data.work_area();
        let updates =
            data.wm
                .set_split_ratio(self.workspace_id, self.divider.split_index, ratio, work_area);
        data.apply_layout_updates_batch(updates, false);
    }

    fn relative_motion(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        focus: Option<(FocusTarget, Point<f64, Logical>)>,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(data, focus, event);
    }

    fn button(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if !handle.current_pressed().contains(&self.start_data.button) {
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    fn axis(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        details: AxisFrame,
    ) {
        handle.axis(data, details);
    }

    fn frame(&mut self, data: &mut NeonState, handle: &mut PointerInnerHandle<'_, NeonState>) {
        handle.frame(data);
    }

    fn gesture_swipe_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeBeginEvent,
    ) {
        handle.gesture_swipe_begin(data, event);
    }

    fn gesture_swipe_update(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeUpdateEvent,
    ) {
        handle.gesture_swipe_update(data, event);
    }

    fn gesture_swipe_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureSwipeEndEvent,
    ) {
        handle.gesture_swipe_end(data, event);
    }

    fn gesture_pinch_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchBeginEvent,
    ) {
        handle.gesture_pinch_begin(data, event);
    }

    fn gesture_pinch_update(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchUpdateEvent,
    ) {
        handle.gesture_pinch_update(data, event);
    }

    fn gesture_pinch_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GesturePinchEndEvent,
    ) {
        handle.gesture_pinch_end(data, event);
    }

    fn gesture_hold_begin(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureHoldBeginEvent,
    ) {
        handle.gesture_hold_begin(data, event);
    }

    fn gesture_hold_end(
        &mut self,
        data: &mut NeonState,
        handle: &mut PointerInnerHandle<'_, NeonState>,
        event: &GestureHoldEndEvent,
    ) {
        handle.gesture_hold_end(data, event);
    }

    fn start_data(&self) -> &PointerGrabStartData<NeonState> {
        &self.start_data
    }

    fn unset(&mut self, data: &mut NeonState) {
        data.hovering_tile_divider = false;
        data.cursor_status = CursorImageStatus::Named(CursorIcon::Default);
        data.needs_redraw = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neon_window_manager::geometry::{Point as WmPoint, Size as WmSize};

    #[test]
    fn clamp_move_location_keeps_window_within_all_four_work_area_edges() {
        let wa = WmRect::new(WmPoint::new(0, 27), WmSize::new(1920, 1001));
        let win_sz: Size<i32, Logical> = (600, 900).into();

        // Off-left and off-top
        assert_eq!(clamp_move_location((-40, 5).into(), win_sz, wa), (0, 27).into());
        // Off-right and off-bottom (behind dock)
        assert_eq!(
            clamp_move_location((1600, 300).into(), win_sz, wa),
            (1320, 128).into()
        );
        // Strictly inside stays untouched
        assert_eq!(clamp_move_location((400, 80).into(), win_sz, wa), (400, 80).into());
    }

    #[test]
    fn compute_clamped_resize_clamps_all_edges_and_respects_min_size_anchor() {
        let wa = WmRect::new(WmPoint::new(0, 27), WmSize::new(1920, 1001));
        let initial = Rectangle::new((1200, 100).into(), (600, 800).into());
        let min_sz: Size<i32, Logical> = (580, 400).into();

        // Shrinking LEFT edge rightward past client min_width (580) must stop at anchor right_edge - 580
        // and NEVER shove the window past its right edge or off-screen.
        let left_shrink = compute_clamped_resize(
            initial,
            ResizeEdge::LEFT,
            (500.0, 0.0).into(),
            min_sz,
            wa,
        );
        assert_eq!(left_shrink.loc.x, 1220);
        assert_eq!(left_shrink.size.w, 580);
        assert_eq!(left_shrink.loc.x + left_shrink.size.w, 1800);

        // Expanding LEFT edge past x = 0 stops at wa.loc.x = 0.
        let left_expand = compute_clamped_resize(
            initial,
            ResizeEdge::LEFT,
            (-2000.0, 0.0).into(),
            min_sz,
            wa,
        );
        assert_eq!(left_expand.loc.x, 0);
        assert_eq!(left_expand.size.w, 1800);

        // Expanding RIGHT + BOTTOM past work_area stops cleanly at wa right/bottom.
        let br_expand = compute_clamped_resize(
            initial,
            ResizeEdge::BOTTOM_RIGHT,
            (500.0, 500.0).into(),
            min_sz,
            wa,
        );
        assert_eq!(br_expand.loc, (1200, 100).into());
        assert_eq!(br_expand.loc.x + br_expand.size.w, 1920);
        assert_eq!(br_expand.loc.y + br_expand.size.h, 1028);

        // Shrinking TOP edge downward past min_height stops at bottom_edge - min_h.
        let top_shrink = compute_clamped_resize(
            initial,
            ResizeEdge::TOP,
            (0.0, 700.0).into(),
            min_sz,
            wa,
        );
        assert_eq!(top_shrink.loc.y, 500);
        assert_eq!(top_shrink.size.h, 400);
        assert_eq!(top_shrink.loc.y + top_shrink.size.h, 900);
    }
}
