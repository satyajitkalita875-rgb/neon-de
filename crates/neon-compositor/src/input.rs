//! Input routing, compositor shortcuts, focus policies, and interactive move/resize grabs.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, GestureBeginEvent,
        GestureEndEvent, GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputBackend,
        InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
        PointerMotionEvent,
    },
    input::{
        keyboard::{FilterResult, Keysym, keysyms},
        pointer::{
            AxisFrame, ButtonEvent, Focus, GestureHoldBeginEvent, GestureHoldEndEvent,
            GesturePinchBeginEvent, GesturePinchEndEvent,
            GesturePinchUpdateEvent as PointerGesturePinchUpdateEvent, GestureSwipeBeginEvent,
            GestureSwipeEndEvent, GestureSwipeUpdateEvent as PointerGestureSwipeUpdateEvent,
            GrabStartData as PointerGrabStartData, MotionEvent,
        },
    },
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel,
    utils::{Rectangle, SERIAL_COUNTER},
    wayland::shell::wlr_layer::KeyboardInteractivity,
};
use tracing::info;

use crate::{
    grabs::{MoveSurfaceGrab, ResizeEdge, ResizeSurfaceGrab, TileSplitResizeGrab},
    state::{NeonState, TitlebarHit},
    window::{FocusPolicy, SnapRegion, window_id},
};
use neon_window_manager::tiling::SplitAxis;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

enum CompositorAction {
    Quit,
    SwitchVt(i32),
    SpawnTerminal,
    ToggleOverview,
    LockSession,
    OpenScreenshotUi,
    ToggleClipboard,
    ToggleDynamicIsland,
    ToggleSpotlight,
    ToggleQuickLook,
    TakeScreenshot,
    CloseFocused,
    CycleFocus,
    ToggleMaximize,
    ToggleFullscreen,
    MinimizeFocused,
    RestoreLastMinimized,
    GatherWindowsToCenter,
    ArrowDir(i32, i32),
    ToggleAutoTiling,
    CycleTilingLayout,
    ToggleWindowFloat,
    ToggleSplitOrientation,
    PromoteToMaster,
    SwapTile(i32, i32),
    ResizeTile(f32, f32),
    ResetTileRatios,
    SwitchWorkspaceNext,
    SwitchWorkspacePrev,
    SwitchWorkspaceIndex(usize),
    MoveFocusedToNextWorkspace,
    MoveFocusedToPrevWorkspace,
}

/// Processes a backend-agnostic Smithay [`InputEvent`] and routes it through NEON DE's seat.
pub fn process_input_event<B: InputBackend>(state: &mut NeonState, event: InputEvent<B>) {
    if !matches!(
        event,
        InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }
    ) {
        state.last_input_activity = std::time::Instant::now();
    }
    match event {
        InputEvent::Keyboard { event } => handle_keyboard::<B>(state, event),
        InputEvent::PointerMotion { event } => handle_pointer_motion::<B>(state, event),
        InputEvent::PointerMotionAbsolute { event } => {
            handle_pointer_motion_absolute::<B>(state, event)
        }
        InputEvent::PointerButton { event } => handle_pointer_button::<B>(state, event),
        InputEvent::PointerAxis { event } => handle_pointer_axis::<B>(state, event),
        InputEvent::TouchDown { event } => {
            handle_touch_pointer::<B, _>(state, &event, Some(ButtonState::Pressed))
        }
        InputEvent::TouchMotion { event } => handle_touch_pointer::<B, _>(state, &event, None),
        InputEvent::TouchUp { event } => {
            if let Some(pointer) = state.seat.get_pointer() {
                let serial = SERIAL_COUNTER.next_serial();
                pointer.button(
                    state,
                    &ButtonEvent {
                        button: BTN_LEFT,
                        state: ButtonState::Released,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(state);
            }
        }
        InputEvent::GestureSwipeBegin { event } => handle_gesture_swipe_begin::<B>(state, event),
        InputEvent::GestureSwipeUpdate { event } => handle_gesture_swipe_update::<B>(state, event),
        InputEvent::GestureSwipeEnd { event } => handle_gesture_swipe_end::<B>(state, event),
        InputEvent::GesturePinchBegin { event } => handle_gesture_pinch_begin::<B>(state, event),
        InputEvent::GesturePinchUpdate { event } => handle_gesture_pinch_update::<B>(state, event),
        InputEvent::GesturePinchEnd { event } => handle_gesture_pinch_end::<B>(state, event),
        InputEvent::GestureHoldBegin { event } => handle_gesture_hold_begin::<B>(state, event),
        InputEvent::GestureHoldEnd { event } => handle_gesture_hold_end::<B>(state, event),
        _ => {}
    }
}

fn handle_keyboard<B: InputBackend>(state: &mut NeonState, event: B::KeyboardKeyEvent) {
    handle_keyboard_raw(
        state,
        event.key_code(),
        event.state(),
        Event::time_msec(&event),
    );
}

/// Injects an XKB keycode (`evdev + 8`) press or release directly into NEON DE's active seat.
///
/// Honors compositor shortcuts and forwards keys to the active Wayland / XWayland / layer-shell
/// keyboard focus cleanly. Callers must enforce lock-screen policy before calling.
pub fn inject_key(state: &mut NeonState, xkb_keycode: u32, pressed: bool) {
    let time = state.now_duration().as_millis() as u32;
    let key_state = if pressed {
        KeyState::Pressed
    } else {
        KeyState::Released
    };
    handle_keyboard_raw(
        state,
        smithay::input::keyboard::Keycode::new(xkb_keycode),
        key_state,
        time,
    );
    state.needs_redraw = true;
    let _ = state.display_handle.flush_clients();
}

fn handle_keyboard_raw(
    state: &mut NeonState,
    keycode: smithay::input::keyboard::Keycode,
    key_state: KeyState,
    time: u32,
) {
    let serial = SERIAL_COUNTER.next_serial();

    let Some(keyboard) = state.seat.get_keyboard() else {
        return;
    };

    let is_locked = state.is_locked();
    let kbd_has_focus = keyboard.current_focus().is_some();
    let no_focused_window = state.wm.focused_id().is_none();
    let overview_open = state.overview_open;
    let action = keyboard.input::<CompositorAction, _>(
        state,
        keycode,
        key_state,
        serial,
        time,
        |_state, modifiers, handle| {
            let sym = handle.modified_sym();

            // Bare-metal TTY VT switching (Ctrl+Alt+F1..F12): always honored, even while locked.
            if key_state == KeyState::Pressed
                && (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12)
                    .contains(&sym.raw())
            {
                let vt = (sym.raw() - keysyms::KEY_XF86Switch_VT_1 + 1) as i32;
                return FilterResult::Intercept(CompositorAction::SwitchVt(vt));
            }

            // Security invariant: while locked via ext_session_lock_v1, forward all keys strictly
            // to the lock screen surface and suppress compositor shortcuts.
            if is_locked {
                return FilterResult::Forward;
            }
            if key_state != KeyState::Pressed {
                return FilterResult::Forward;
            }

            // Emergency / nested exit
            if modifiers.ctrl && modifiers.alt && sym == Keysym::from(keysyms::KEY_Escape) {
                return FilterResult::Intercept(CompositorAction::Quit);
            }

            // GNOME-style interactive screenshot UI: Print key, Super+Shift+S, or Super+Shift+4
            if sym == Keysym::from(keysyms::KEY_Print) {
                return FilterResult::Intercept(CompositorAction::OpenScreenshotUi);
            }
            if modifiers.logo
                && modifiers.shift
                && (sym == Keysym::from(keysyms::KEY_s)
                    || sym == Keysym::from(keysyms::KEY_S)
                    || sym == Keysym::from(keysyms::KEY_4)
                    || sym == Keysym::from(keysyms::KEY_dollar))
            {
                return FilterResult::Intercept(CompositorAction::OpenScreenshotUi);
            }
            // Instant full-screen screenshot: macOS Super+Shift+3
            if modifiers.logo
                && modifiers.shift
                && (sym == Keysym::from(keysyms::KEY_3)
                    || sym == Keysym::from(keysyms::KEY_numbersign))
            {
                return FilterResult::Intercept(CompositorAction::TakeScreenshot);
            }

            // Standard Linux terminal shortcut: Ctrl+Alt+T
            if modifiers.ctrl
                && modifiers.alt
                && (sym == Keysym::from(keysyms::KEY_t) || sym == Keysym::from(keysyms::KEY_T))
            {
                return FilterResult::Intercept(CompositorAction::SpawnTerminal);
            }

            // Dynamic workspace navigation: Ctrl+Alt+Left/Right or Super+Page_Up/Page_Down
            if modifiers.ctrl && modifiers.alt && !modifiers.shift {
                if sym == Keysym::from(keysyms::KEY_Right) {
                    return FilterResult::Intercept(CompositorAction::SwitchWorkspaceNext);
                }
                if sym == Keysym::from(keysyms::KEY_Left) {
                    return FilterResult::Intercept(CompositorAction::SwitchWorkspacePrev);
                }
            }
            if modifiers.ctrl && modifiers.alt && modifiers.shift {
                if sym == Keysym::from(keysyms::KEY_Right) {
                    return FilterResult::Intercept(CompositorAction::MoveFocusedToNextWorkspace);
                }
                if sym == Keysym::from(keysyms::KEY_Left) {
                    return FilterResult::Intercept(CompositorAction::MoveFocusedToPrevWorkspace);
                }
            }

            if modifiers.logo {
                if modifiers.ctrl && !modifiers.shift && !modifiers.alt {
                    if sym == Keysym::from(keysyms::KEY_Left) {
                        return FilterResult::Intercept(CompositorAction::ResizeTile(-0.05, 0.0));
                    }
                    if sym == Keysym::from(keysyms::KEY_Right) {
                        return FilterResult::Intercept(CompositorAction::ResizeTile(0.05, 0.0));
                    }
                    if sym == Keysym::from(keysyms::KEY_Up) {
                        return FilterResult::Intercept(CompositorAction::ResizeTile(0.0, -0.05));
                    }
                    if sym == Keysym::from(keysyms::KEY_Down) {
                        return FilterResult::Intercept(CompositorAction::ResizeTile(0.0, 0.05));
                    }
                    if sym == Keysym::from(keysyms::KEY_0)
                        || sym == Keysym::from(keysyms::KEY_equal)
                    {
                        return FilterResult::Intercept(CompositorAction::ResetTileRatios);
                    }
                } else if modifiers.shift {
                    if sym == Keysym::from(keysyms::KEY_Page_Down) {
                        return FilterResult::Intercept(
                            CompositorAction::MoveFocusedToNextWorkspace,
                        );
                    }
                    if sym == Keysym::from(keysyms::KEY_Page_Up) {
                        return FilterResult::Intercept(
                            CompositorAction::MoveFocusedToPrevWorkspace,
                        );
                    }
                    if sym == Keysym::from(keysyms::KEY_H) || sym == Keysym::from(keysyms::KEY_h) {
                        return FilterResult::Intercept(CompositorAction::RestoreLastMinimized);
                    }
                    if sym == Keysym::from(keysyms::KEY_T) || sym == Keysym::from(keysyms::KEY_t) {
                        return FilterResult::Intercept(CompositorAction::CycleTilingLayout);
                    }
                    if sym == Keysym::from(keysyms::KEY_F) || sym == Keysym::from(keysyms::KEY_f) {
                        return FilterResult::Intercept(CompositorAction::ToggleWindowFloat);
                    }
                    if sym == Keysym::from(keysyms::KEY_C) || sym == Keysym::from(keysyms::KEY_c) {
                        return FilterResult::Intercept(CompositorAction::GatherWindowsToCenter);
                    }
                    if sym == Keysym::from(keysyms::KEY_Return) {
                        return FilterResult::Intercept(CompositorAction::PromoteToMaster);
                    }
                    if sym == Keysym::from(keysyms::KEY_Left) {
                        return FilterResult::Intercept(CompositorAction::SwapTile(-1, 0));
                    }
                    if sym == Keysym::from(keysyms::KEY_Right) {
                        return FilterResult::Intercept(CompositorAction::SwapTile(1, 0));
                    }
                    if sym == Keysym::from(keysyms::KEY_Up) {
                        return FilterResult::Intercept(CompositorAction::SwapTile(0, -1));
                    }
                    if sym == Keysym::from(keysyms::KEY_Down) {
                        return FilterResult::Intercept(CompositorAction::SwapTile(0, 1));
                    }
                } else {
                    if sym == Keysym::from(keysyms::KEY_Return) {
                        return FilterResult::Intercept(CompositorAction::SpawnTerminal);
                    }
                    if sym == Keysym::from(keysyms::KEY_space)
                        || sym == Keysym::from(keysyms::KEY_a)
                        || sym == Keysym::from(keysyms::KEY_A)
                    {
                        return FilterResult::Intercept(CompositorAction::ToggleOverview);
                    }
                    if sym == Keysym::from(keysyms::KEY_l) || sym == Keysym::from(keysyms::KEY_L) {
                        return FilterResult::Intercept(CompositorAction::LockSession);
                    }
                    if sym == Keysym::from(keysyms::KEY_q) || sym == Keysym::from(keysyms::KEY_Q) {
                        return FilterResult::Intercept(CompositorAction::CloseFocused);
                    }
                    if sym == Keysym::from(keysyms::KEY_Page_Down) {
                        return FilterResult::Intercept(CompositorAction::SwitchWorkspaceNext);
                    }
                    if sym == Keysym::from(keysyms::KEY_Page_Up) {
                        return FilterResult::Intercept(CompositorAction::SwitchWorkspacePrev);
                    }
                    if sym == Keysym::from(keysyms::KEY_Left) {
                        return FilterResult::Intercept(CompositorAction::ArrowDir(-1, 0));
                    }
                    if sym == Keysym::from(keysyms::KEY_Right) {
                        return FilterResult::Intercept(CompositorAction::ArrowDir(1, 0));
                    }
                    if sym == Keysym::from(keysyms::KEY_Up) {
                        return FilterResult::Intercept(CompositorAction::ArrowDir(0, -1));
                    }
                    if sym == Keysym::from(keysyms::KEY_Down) {
                        return FilterResult::Intercept(CompositorAction::ArrowDir(0, 1));
                    }
                    if sym == Keysym::from(keysyms::KEY_m) || sym == Keysym::from(keysyms::KEY_M) {
                        return FilterResult::Intercept(CompositorAction::ToggleMaximize);
                    }
                    if sym == Keysym::from(keysyms::KEY_t) || sym == Keysym::from(keysyms::KEY_T) {
                        return FilterResult::Intercept(CompositorAction::ToggleAutoTiling);
                    }
                    if sym == Keysym::from(keysyms::KEY_v) || sym == Keysym::from(keysyms::KEY_V) {
                        return FilterResult::Intercept(CompositorAction::ToggleClipboard);
                    }
                    if sym == Keysym::from(keysyms::KEY_n) || sym == Keysym::from(keysyms::KEY_N) {
                        return FilterResult::Intercept(CompositorAction::ToggleDynamicIsland);
                    }
                    if sym == Keysym::from(keysyms::KEY_s) || sym == Keysym::from(keysyms::KEY_S) {
                        return FilterResult::Intercept(CompositorAction::ToggleSpotlight);
                    }
                    if sym == Keysym::from(keysyms::KEY_j) || sym == Keysym::from(keysyms::KEY_J) {
                        return FilterResult::Intercept(CompositorAction::ToggleSplitOrientation);
                    }
                    if sym == Keysym::from(keysyms::KEY_f)
                        || sym == Keysym::from(keysyms::KEY_F)
                        || sym == Keysym::from(keysyms::KEY_F11)
                    {
                        return FilterResult::Intercept(CompositorAction::ToggleFullscreen);
                    }
                    if sym == Keysym::from(keysyms::KEY_h) || sym == Keysym::from(keysyms::KEY_H) {
                        return FilterResult::Intercept(CompositorAction::MinimizeFocused);
                    }
                    if sym == Keysym::from(keysyms::KEY_c) || sym == Keysym::from(keysyms::KEY_C) {
                        return FilterResult::Intercept(CompositorAction::GatherWindowsToCenter);
                    }
                    if !modifiers.ctrl
                        && !modifiers.alt
                        && let Some(ws_idx) = digit_keysym_to_workspace_index(sym).or_else(|| {
                            handle
                                .raw_syms()
                                .iter()
                                .copied()
                                .find_map(digit_keysym_to_workspace_index)
                        })
                    {
                        return FilterResult::Intercept(CompositorAction::SwitchWorkspaceIndex(
                            ws_idx,
                        ));
                    }
                }
            }

            if modifiers.alt
                && (sym == Keysym::from(keysyms::KEY_q) || sym == Keysym::from(keysyms::KEY_Q))
            {
                return FilterResult::Intercept(CompositorAction::CloseFocused);
            }

            if modifiers.alt && !modifiers.ctrl && sym == Keysym::from(keysyms::KEY_space) {
                return FilterResult::Intercept(CompositorAction::ToggleSpotlight);
            }

            if modifiers.ctrl
                && !modifiers.alt
                && !modifiers.logo
                && !modifiers.shift
                && sym == Keysym::from(keysyms::KEY_space)
                && no_focused_window
                && !overview_open
                && !kbd_has_focus
            {
                return FilterResult::Intercept(CompositorAction::ToggleQuickLook);
            }

            if modifiers.alt && sym == Keysym::from(keysyms::KEY_F1) {
                return FilterResult::Intercept(CompositorAction::ToggleOverview);
            }

            if modifiers.alt && sym == Keysym::from(keysyms::KEY_Tab) {
                return FilterResult::Intercept(CompositorAction::CycleFocus);
            }

            FilterResult::Forward
        },
    );

    if let Some(action) = action {
        match action {
            CompositorAction::Quit => {
                info!("Ctrl+Alt+Escape pressed; exiting NEON DE session");
                state.loop_signal.stop();
            }
            CompositorAction::SwitchVt(vt) => state.switch_vt(vt),
            CompositorAction::SpawnTerminal => state.spawn_terminal(),
            CompositorAction::ToggleOverview => {
                state.toggle_overview(serial);
            }
            CompositorAction::LockSession => {
                state.lock_session();
            }
            CompositorAction::OpenScreenshotUi => {
                state.pending_screenshot_ui = true;
            }
            CompositorAction::ToggleClipboard => {
                state.pending_clipboard_toggle = true;
                state.needs_redraw = true;
            }
            CompositorAction::ToggleDynamicIsland => {
                state.pending_island_toggle = true;
                state.needs_redraw = true;
            }
            CompositorAction::ToggleSpotlight => {
                state.pending_spotlight_toggle = true;
                state.needs_redraw = true;
            }
            CompositorAction::ToggleQuickLook => {
                state.pending_quick_look_toggle = true;
                state.needs_redraw = true;
            }
            CompositorAction::TakeScreenshot => {
                state.request_screenshot(None, None);
            }
            CompositorAction::CloseFocused => state.close_focused_window(),
            CompositorAction::CycleFocus => state.cycle_focus(serial),
            CompositorAction::ToggleMaximize => state.toggle_maximize_focused(),
            CompositorAction::ToggleFullscreen => state.toggle_fullscreen_focused(),
            CompositorAction::MinimizeFocused => state.minimize_focused(serial),
            CompositorAction::RestoreLastMinimized => state.restore_last_minimized(serial),
            CompositorAction::GatherWindowsToCenter => {
                state.gather_windows_to_center();
            }
            CompositorAction::ArrowDir(dx, dy) => {
                if state.wm.is_auto_tiling() {
                    let focused_maximized = state
                        .wm
                        .focused_id()
                        .and_then(|id| state.wm.get(id))
                        .is_some_and(|w| w.mode.is_maximized());
                    if dy > 0 && focused_maximized {
                        state.toggle_maximize_focused();
                    } else {
                        state.focus_tiled_in_direction(dx, dy, serial);
                    }
                } else {
                    match (dx, dy) {
                        (-1, 0) => state.snap_focused(SnapRegion::LeftHalf),
                        (1, 0) => state.snap_focused(SnapRegion::RightHalf),
                        (0, -1) => state.toggle_maximize_focused(),
                        (0, 1) => state.unmaximize_or_minimize_focused(serial),
                        _ => {}
                    }
                }
            }
            CompositorAction::ToggleAutoTiling => state.toggle_auto_tiling(),
            CompositorAction::CycleTilingLayout => state.cycle_tiling_layout(),
            CompositorAction::ToggleWindowFloat => state.toggle_window_float(None),
            CompositorAction::ToggleSplitOrientation => state.toggle_focused_split_orientation(),
            CompositorAction::PromoteToMaster => state.promote_focused_to_master(),
            CompositorAction::SwapTile(dx, dy) => state.swap_focused_tile_in_direction(dx, dy),
            CompositorAction::ResizeTile(dx, dy) => state.resize_focused_tile(dx, dy),
            CompositorAction::ResetTileRatios => state.reset_active_workspace_tile_ratios(),
            CompositorAction::SwitchWorkspaceNext => {
                state.switch_workspace_next(serial);
            }
            CompositorAction::SwitchWorkspacePrev => {
                state.switch_workspace_prev(serial);
            }
            CompositorAction::SwitchWorkspaceIndex(index) => {
                state.switch_workspace_index(index, serial);
            }
            CompositorAction::MoveFocusedToNextWorkspace => {
                state.move_focused_to_next_workspace(true, serial);
            }
            CompositorAction::MoveFocusedToPrevWorkspace => {
                state.move_focused_to_prev_workspace(true, serial);
            }
        }
    }
}

fn digit_keysym_to_workspace_index(sym: Keysym) -> Option<usize> {
    let raw = sym.raw();
    if (keysyms::KEY_1..=keysyms::KEY_9).contains(&raw) {
        return Some((raw - keysyms::KEY_1) as usize);
    }
    if raw == keysyms::KEY_0 {
        return Some(9);
    }
    // Numpad digits (NumLock ON)
    if (keysyms::KEY_KP_1..=keysyms::KEY_KP_9).contains(&raw) {
        return Some((raw - keysyms::KEY_KP_1) as usize);
    }
    if raw == keysyms::KEY_KP_0 {
        return Some(9);
    }
    // Numpad navigation keysyms (NumLock OFF) so Super + Numpad 1..9/0 always works
    match raw {
        keysyms::KEY_KP_End => Some(0),
        keysyms::KEY_KP_Down => Some(1),
        keysyms::KEY_KP_Page_Down => Some(2),
        keysyms::KEY_KP_Left => Some(3),
        keysyms::KEY_KP_Begin => Some(4),
        keysyms::KEY_KP_Right => Some(5),
        keysyms::KEY_KP_Home => Some(6),
        keysyms::KEY_KP_Up => Some(7),
        keysyms::KEY_KP_Page_Up => Some(8),
        keysyms::KEY_KP_Insert => Some(9),
        _ => None,
    }
}

fn apply_pointer_motion_at(
    state: &mut NeonState,
    pos: smithay::utils::Point<f64, smithay::utils::Logical>,
    time: u32,
) {
    state.pointer_location = pos;
    state.needs_redraw = true;

    // Update hover highlight for SSD titlebar controls (Close=1, Minimize=2, Maximize=3).
    let (hovered_tb, hovered_btn) =
        if !state.is_locked() && state.upper_layer_surface_under(pos).is_none() {
            state
                .ssd_titlebar_hit_test(pos)
                .and_then(|(id, _, hit)| match hit {
                    TitlebarHit::Close => Some((Some(id), 1u8)),
                    TitlebarHit::Minimize => Some((Some(id), 2u8)),
                    TitlebarHit::Maximize => Some((Some(id), 3u8)),
                    TitlebarHit::Drag => None,
                })
                .unwrap_or((None, 0))
        } else {
            (None, 0)
        };
    if state.hovered_titlebar_window != hovered_tb || state.hovered_titlebar_button != hovered_btn {
        state.hovered_titlebar_window = hovered_tb;
        state.hovered_titlebar_button = hovered_btn;
        state.needs_redraw = true;
    }

    // Show crisp resize cursor when hovering an interactive gap/divider between tiled windows.
    let pointer_grabbed = state
        .seat
        .get_pointer()
        .map(|p| p.is_grabbed())
        .unwrap_or(false);
    if !pointer_grabbed
        && !state.is_locked()
        && state.wm.is_auto_tiling()
        && hovered_tb.is_none()
        && state.upper_layer_surface_under(pos).is_none()
    {
        let covered_by_non_tiled = state
            .window_under(pos)
            .and_then(|(w, _)| window_id(&w))
            .and_then(|id| state.wm.get(id))
            .is_some_and(|w| !w.mode.is_tiled());
        let active_ws = state.wm.active_workspace_id();
        let wa = state.work_area();
        if !covered_by_non_tiled
            && let Some(div) = state
                .wm
                .divider_at_point(active_ws, pos.x.round() as i32, pos.y.round() as i32, wa)
        {
            let icon = match div.axis {
                SplitAxis::VerticalDivider => smithay::input::pointer::CursorIcon::EwResize,
                SplitAxis::HorizontalDivider => smithay::input::pointer::CursorIcon::NsResize,
            };
            state.cursor_status = smithay::input::pointer::CursorImageStatus::Named(icon);
            state.hovering_tile_divider = true;
        } else if state.hovering_tile_divider {
            state.hovering_tile_divider = false;
            state.cursor_status = smithay::input::pointer::CursorImageStatus::Named(
                smithay::input::pointer::CursorIcon::Default,
            );
        }
    } else if state.hovering_tile_divider && !pointer_grabbed {
        state.hovering_tile_divider = false;
        state.cursor_status = smithay::input::pointer::CursorImageStatus::Named(
            smithay::input::pointer::CursorIcon::Default,
        );
    }

    let serial = SERIAL_COUNTER.next_serial();
    let mut under = if state.is_locked() {
        state
            .lock_state
            .primary_surface()
            .cloned()
            .map(|s| (s.into(), (0.0, 0.0).into()))
    } else {
        state.surface_under(pos)
    };

    let mut routed_to_xdnd = false;
    if state.active_dnd_source.is_some()
        && !state.is_locked()
        && state.seat.get_pointer().is_some_and(|p| p.is_grabbed())
    {
        if state.upper_layer_surface_under(pos).is_none()
            && let Some((window, loc)) = state.window_under(pos)
            && let Some(x11) = window.x11_surface()
            && let Some(bridge) = state.xdnd_bridge.clone()
            && let Some(ref bridge_surf) = state.xdnd_bridge_surface
            && bridge.borrow_mut().on_drag_motion(x11.window_id(), pos, time)
        {
            under = Some((bridge_surf.clone().into(), loc.to_f64()));
            routed_to_xdnd = true;
        } else if let Some(ref bridge) = state.xdnd_bridge {
            bridge.borrow_mut().on_drag_leave();
        }
    }

    // Optional FocusFollowsMouse policy (ClickToFocus remains default; disabled while locked).
    // Never pull focus off a visible transient/modal child dialog (e.g. DaVinci Resolve's
    // "Create New Project") back onto its parent window behind it.
    if !state.is_locked()
        && state.wm.focus_policy() == FocusPolicy::FocusFollowsMouse
        && let Some((window, _)) = state.window_under(pos)
        && let Some(hovered_id) = window_id(&window)
        && Some(hovered_id) != state.wm.focused_id()
        && state.wm.visible_transient_children(hovered_id).is_empty()
    {
        state.focus_window_with_raise(Some(&window), serial, false);
    }

    if let Some(pointer) = state.seat.get_pointer() {
        pointer.motion(
            state,
            under,
            &MotionEvent {
                location: pos,
                serial,
                time,
            },
        );
        pointer.frame(state);
    }

    if routed_to_xdnd {
        let _ = state.display_handle.flush_clients();
        if let Some(ref bridge) = state.xdnd_bridge {
            bridge.borrow_mut().pump_wayland();
        }
    }
}

fn handle_pointer_motion<B: InputBackend>(state: &mut NeonState, event: B::PointerMotionEvent) {
    let new_pos = state.clamp_pointer_location(state.pointer_location + event.delta());
    apply_pointer_motion_at(state, new_pos, event.time_msec());
}

fn handle_pointer_motion_absolute<B: InputBackend>(
    state: &mut NeonState,
    event: B::PointerMotionAbsoluteEvent,
) {
    let output_size = state.output_logical_size();
    let output_geo = Rectangle::from_size(output_size);
    let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();
    apply_pointer_motion_at(state, pos, event.time_msec());
}

fn handle_touch_pointer<B: InputBackend, E: AbsolutePositionEvent<B>>(
    state: &mut NeonState,
    event: &E,
    button_state: Option<ButtonState>,
) {
    let output_size = state.output_logical_size();
    let output_geo = Rectangle::from_size(output_size);
    let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();
    apply_pointer_motion_at(state, pos, event.time_msec());

    if let Some(bstate) = button_state
        && let Some(pointer) = state.seat.get_pointer()
    {
        let serial = SERIAL_COUNTER.next_serial();
        pointer.button(
            state,
            &ButtonEvent {
                button: BTN_LEFT,
                state: bstate,
                serial,
                time: event.time_msec(),
            },
        );
        pointer.frame(state);
    }
}

/// Injects an absolute logical pointer move and flushes Wayland clients immediately.
pub fn inject_pointer_move(state: &mut NeonState, x: f64, y: f64) -> (f64, f64) {
    let pos = state.clamp_pointer_location((x, y).into());
    let time = state.now_duration().as_millis() as u32;
    apply_pointer_motion_at(state, pos, time);
    let _ = state.display_handle.flush_clients();
    (state.pointer_location.x, state.pointer_location.y)
}

/// Injects a Linux evdev mouse button press or release (optionally moving to `(x, y)` first).
pub fn inject_pointer_button(
    state: &mut NeonState,
    x: Option<f64>,
    y: Option<f64>,
    button: u32,
    pressed: bool,
) -> (f64, f64) {
    let time = state.now_duration().as_millis() as u32;
    if let (Some(px), Some(py)) = (x, y) {
        let pos = state.clamp_pointer_location((px, py).into());
        apply_pointer_motion_at(state, pos, time);
    }
    let button_state = if pressed {
        ButtonState::Pressed
    } else {
        ButtonState::Released
    };
    handle_pointer_button_raw(state, button, button_state, time);
    state.needs_redraw = true;
    let _ = state.display_handle.flush_clients();
    (state.pointer_location.x, state.pointer_location.y)
}

/// Injects pointer scroll wheel deltas (optionally moving to `(x, y)` first).
pub fn inject_pointer_scroll(
    state: &mut NeonState,
    x: Option<f64>,
    y: Option<f64>,
    dx: f64,
    dy: f64,
) -> (f64, f64) {
    let time = state.now_duration().as_millis() as u32;
    if let (Some(px), Some(py)) = (x, y) {
        let pos = state.clamp_pointer_location((px, py).into());
        apply_pointer_motion_at(state, pos, time);
    }
    let mut frame = AxisFrame::new(time).source(AxisSource::Wheel);
    if dx.abs() > 1e-4 {
        let clamped_x = dx.clamp(-2400.0, 2400.0);
        frame = frame
            .value(Axis::Horizontal, clamped_x)
            .v120(Axis::Horizontal, (clamped_x / 15.0 * 120.0).round() as i32);
    }
    if dy.abs() > 1e-4 {
        let clamped_y = dy.clamp(-2400.0, 2400.0);
        frame = frame
            .value(Axis::Vertical, clamped_y)
            .v120(Axis::Vertical, (clamped_y / 15.0 * 120.0).round() as i32);
    }
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.axis(state, frame);
        pointer.frame(state);
    }
    state.needs_redraw = true;
    let _ = state.display_handle.flush_clients();
    (state.pointer_location.x, state.pointer_location.y)
}

fn handle_pointer_button<B: InputBackend>(state: &mut NeonState, event: B::PointerButtonEvent) {
    handle_pointer_button_raw(
        state,
        event.button_code(),
        event.state(),
        event.time_msec(),
    );
}

fn handle_pointer_button_raw(
    state: &mut NeonState,
    button: u32,
    button_state: ButtonState,
    time_msec: u32,
) {
    let Some(pointer) = state.seat.get_pointer() else {
        return;
    };

    let serial = SERIAL_COUNTER.next_serial();

    if !state.is_locked() && button_state == ButtonState::Pressed && !pointer.is_grabbed() {
        let pos = state.pointer_location;
        // Refresh pointer focus before delivering the press if a newly-mapped surface (such as
        // Quick Settings' click-catcher backdrop) appeared underneath a stationary cursor.
        let under = state.surface_under(pos);
        let cur_id = pointer.current_focus().and_then(|f| f.wl_surface_id());
        let under_id = under.as_ref().and_then(|(f, _)| f.wl_surface_id());
        if cur_id != under_id {
            pointer.motion(
                state,
                under,
                &MotionEvent {
                    location: pos,
                    serial: SERIAL_COUNTER.next_serial(),
                    time: time_msec,
                },
            );
            pointer.frame(state);
        }

        let (alt_held, super_held, shift_held) = state
            .seat
            .get_keyboard()
            .map(|kbd| {
                let m = kbd.modifier_state();
                (m.alt, m.logo, m.shift)
            })
            .unwrap_or((false, false, false));

        // If clicking an upper layer-shell surface (Panel, Dock, Overview, Context Menu),
        // deliver the click directly to the layer surface.
        if let Some((layer_surface, _, interactivity)) = state.upper_layer_surface_under(pos) {
            if matches!(
                interactivity,
                KeyboardInteractivity::OnDemand | KeyboardInteractivity::Exclusive
            ) && let Some(keyboard) = state.seat.get_keyboard()
            {
                keyboard.set_focus(state, Some(layer_surface.into()), serial);
            }
        } else if button == BTN_RIGHT
            && let Some((id, window, _hit)) = state.ssd_titlebar_hit_test(pos)
        {
            // Right-clicking a server-side macOS titlebar opens the OS Window Context Menu.
            state.focus_window(Some(&window), serial);
            state.pending_context_menu = Some((
                pos.x.round() as i32,
                pos.y.round() as i32,
                neon_ipc::ContextMenuTarget::Window { window_id: id.0 },
            ));
            state.needs_redraw = true;
            return;
        } else if button == BTN_LEFT
            && let Some((id, window, hit)) = state.ssd_titlebar_hit_test(pos)
        {
            // Clicked a server-side macOS titlebar (traffic-light Close/Minimize/Maximize or drag).
            state.focus_window(Some(&window), serial);
            state.needs_redraw = true;
            match hit {
                TitlebarHit::Close => {
                    state.close_window_by_id(id);
                    return;
                }
                TitlebarHit::Minimize => {
                    state.minimize_window(id, serial);
                    return;
                }
                TitlebarHit::Maximize => {
                    state.toggle_maximize_window(id);
                    return;
                }
                TitlebarHit::Drag => {
                    let now_inst = std::time::Instant::now();
                    let dbl_ms = u64::from(state.config.input.double_click_ms.clamp(200, 600));
                    let is_double_click = state.last_titlebar_click.is_some_and(
                        |(prev_id, prev_at, prev_pos)| {
                            prev_id == id
                                && now_inst.saturating_duration_since(prev_at)
                                    <= std::time::Duration::from_millis(dbl_ms)
                                && (pos.x - prev_pos.x).hypot(pos.y - prev_pos.y) <= 8.0
                        },
                    );
                    if is_double_click {
                        state.last_titlebar_click = None;
                        state.toggle_maximize_window(id);
                        return;
                    }
                    state.last_titlebar_click = Some((id, now_inst, pos));

                    let is_tiled = state
                        .wm
                        .get(id)
                        .map(|r| r.mode.is_tiled())
                        .unwrap_or(false);
                    let is_non_floating = state
                        .wm
                        .get(id)
                        .map(|r| !r.mode.is_floating() && !r.mode.is_tiled())
                        .unwrap_or(false);
                    if let Some(window_loc) = state.space.element_location(&window) {
                        let start_data = PointerGrabStartData {
                            focus: state.surface_under(pos),
                            button,
                            location: pos,
                        };
                        let grab = MoveSurfaceGrab {
                            start_data,
                            window,
                            initial_window_location: window_loc,
                            pending_unmaximize: is_non_floating,
                            pending_tile_drag: is_tiled,
                            committed: false,
                        };
                        pointer.set_grab(state, grab, serial, Focus::Clear);
                    }
                    return;
                }
            }
        } else if button == BTN_LEFT
            && !super_held
            && !alt_held
            && state.wm.is_auto_tiling()
            && !state
                .window_under(pos)
                .and_then(|(w, _)| window_id(&w))
                .and_then(|id| state.wm.get(id))
                .is_some_and(|w| !w.mode.is_tiled())
            && let Some(div) = state.wm.divider_at_point(
                state.wm.active_workspace_id(),
                pos.x.round() as i32,
                pos.y.round() as i32,
                state.work_area(),
            )
        {
            // Direct mouse drag on the gap/divider between two tiled panes resizes the split live!
            let icon = match div.axis {
                SplitAxis::VerticalDivider => smithay::input::pointer::CursorIcon::EwResize,
                SplitAxis::HorizontalDivider => smithay::input::pointer::CursorIcon::NsResize,
            };
            state.cursor_status = smithay::input::pointer::CursorImageStatus::Named(icon);
            state.needs_redraw = true;
            let start_data = PointerGrabStartData {
                focus: state.surface_under(pos),
                button,
                location: pos,
            };
            let ws_id = state.wm.active_workspace_id();
            let grab = TileSplitResizeGrab::start(start_data, ws_id, div);
            pointer.set_grab(state, grab, serial, Focus::Clear);
            return;
        } else if let Some((window, mut window_loc)) = state.window_under(pos) {
            // Click-to-focus & raise; if this window currently owns a visible transient/modal
            // child dialog (e.g. DaVinci Resolve's "Create New Project"), keep that child
            // raised and focused instead of stealing X11 input focus back onto its parent.
            let focus_target = window_id(&window)
                .and_then(|id| state.wm.visible_transient_children(id).into_iter().last())
                .and_then(|child_id| state.find_window_by_id(child_id))
                .unwrap_or_else(|| window.clone());
            state.focus_window(Some(&focus_target), serial);

            // Super+Shift+Right-Click opens the OS Window Context Menu on any window (CSD or SSD).
            if super_held
                && shift_held
                && button == BTN_RIGHT
                && let Some(id) = window_id(&window)
            {
                state.pending_context_menu = Some((
                    pos.x.round() as i32,
                    pos.y.round() as i32,
                    neon_ipc::ContextMenuTarget::Window { window_id: id.0 },
                ));
                state.needs_redraw = true;
                return;
            }

            // Super+Left-Click interactive window Move (keeps Alt+Left-Click free for in-app
            // shortcuts such as color pickers / clone tools in image editors, multi-cursor, etc.;
            // auto-unmaximizes/unsnaps cleanly; keeps tiled windows tiled so drag-to-swap works).
            if super_held && button == BTN_LEFT {
                let old_loc = window_loc;
                let old_size = window.geometry().size;
                if let Some(id) = window_id(&window) {
                    let is_tiled = state
                        .wm
                        .get(id)
                        .map(|r| r.mode.is_tiled())
                        .unwrap_or(false);
                    let was_non_floating = state
                        .wm
                        .get(id)
                        .map(|r| !r.mode.is_floating() && !r.mode.is_tiled())
                        .unwrap_or(false);
                    if !is_tiled {
                        let work_area = state.effective_work_area_for(id);
                        if let Some(update) = state.wm.set_floating(id, work_area) {
                            if let Some(x11) = window.x11_surface() {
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
                            state.apply_layout_update(&update);
                            // Keep pointer proportionally positioned over the restored window when
                            // dragging out of maximized/snapped mode.
                            if was_non_floating && old_size.w > 0 {
                                let new_w = update
                                    .configure_size
                                    .map(|s| s.w)
                                    .unwrap_or(old_size.w)
                                    .max(200);
                                let ratio_x = ((pos.x - old_loc.x as f64) / old_size.w as f64)
                                    .clamp(0.12, 0.88);
                                let raw_x = (pos.x - new_w as f64 * ratio_x).round() as i32;
                                let raw_y = (pos.y - 24.0).round() as i32;
                                let adjusted: smithay::utils::Point<i32, smithay::utils::Logical> =
                                    (raw_x, raw_y).into();
                                state.space.map_element(window.clone(), adjusted, true);
                                state
                                    .wm
                                    .set_floating_location(id, crate::window::to_wm_point(adjusted));
                                if let Some(x11) = window.x11_surface() {
                                    let mut g = x11.geometry();
                                    g.loc = adjusted;
                                    let _ = x11.configure(g);
                                }
                                window_loc = adjusted;
                            } else if let Some(loc) = state.space.element_location(&window) {
                                window_loc = loc;
                            }
                        }
                    }
                }
                let is_tiled = window_id(&window)
                    .and_then(|id| state.wm.get(id))
                    .map(|r| r.mode.is_tiled())
                    .unwrap_or(false);
                if !is_tiled {
                    state.cursor_status = smithay::input::pointer::CursorImageStatus::Named(
                        smithay::input::pointer::CursorIcon::Grabbing,
                    );
                }
                state.needs_redraw = true;
                let start_data = PointerGrabStartData {
                    focus: state.surface_under(pos),
                    button,
                    location: pos,
                };
                let grab = MoveSurfaceGrab {
                    start_data,
                    window,
                    initial_window_location: window_loc,
                    pending_unmaximize: false,
                    pending_tile_drag: is_tiled,
                    committed: false,
                };
                pointer.set_grab(state, grab, serial, Focus::Clear);
                return;
            }

            // Super+Right-Click interactive quadrant-smart window Resize (keeps Alt+Right-Click free
            // for in-app shortcuts such as brush size / zoom in creative tools; live split-divider
            // resize when the window is tiled!).
            if super_held && button == BTN_RIGHT {
                if let Some(id) = window_id(&window) {
                    let is_tiled = state.wm.is_auto_tiling()
                        && state.wm.get(id).is_some_and(|w| w.mode.is_tiled());
                    if is_tiled {
                        let initial_size = window.geometry().size;
                        let rel_x = pos.x - window_loc.x as f64;
                        let rel_y = pos.y - window_loc.y as f64;
                        let horiz_pos = rel_x >= initial_size.w as f64 * 0.5;
                        let vert_pos = rel_y >= initial_size.h as f64 * 0.5;
                        let dx_norm = ((rel_x / initial_size.w.max(1) as f64) - 0.5).abs();
                        let dy_norm = ((rel_y / initial_size.h.max(1) as f64) - 0.5).abs();
                        let prefer_vert_div = dx_norm >= dy_norm;
                        let wa = state.work_area();
                        let ws_id = state
                            .wm
                            .get(id)
                            .map(|w| w.workspace_id)
                            .unwrap_or_else(|| state.wm.active_workspace_id());
                        let chosen = state
                            .wm
                            .divider_for_window_edge(
                                id,
                                prefer_vert_div,
                                if prefer_vert_div { horiz_pos } else { vert_pos },
                                wa,
                            )
                            .or_else(|| {
                                state.wm.divider_for_window_edge(
                                    id,
                                    !prefer_vert_div,
                                    if !prefer_vert_div { horiz_pos } else { vert_pos },
                                    wa,
                                )
                            });
                        if let Some(div) = chosen {
                            let icon = match div.axis {
                                SplitAxis::VerticalDivider => {
                                    smithay::input::pointer::CursorIcon::EwResize
                                }
                                SplitAxis::HorizontalDivider => {
                                    smithay::input::pointer::CursorIcon::NsResize
                                }
                            };
                            state.cursor_status =
                                smithay::input::pointer::CursorImageStatus::Named(icon);
                            state.needs_redraw = true;
                            let start_data = PointerGrabStartData {
                                focus: state.surface_under(pos),
                                button,
                                location: pos,
                            };
                            let grab = TileSplitResizeGrab::start(start_data, ws_id, div);
                            pointer.set_grab(state, grab, serial, Focus::Clear);
                        }
                        return;
                    }
                    let work_area = state.effective_work_area_for(id);
                    if let Some(update) = state.wm.set_floating(id, work_area) {
                        if let Some(x11) = window.x11_surface() {
                            let _ = x11.set_maximized(false);
                            let _ = x11.set_fullscreen(false);
                        }
                        state.apply_layout_update(&update);
                        if let Some(loc) = state.space.element_location(&window) {
                            window_loc = loc;
                        }
                    }
                }
                let initial_size = window.geometry().size;
                let rel_x = pos.x - window_loc.x as f64;
                let rel_y = pos.y - window_loc.y as f64;
                let horiz = if rel_x < initial_size.w as f64 * 0.5 {
                    ResizeEdge::LEFT
                } else {
                    ResizeEdge::RIGHT
                };
                let vert = if rel_y < initial_size.h as f64 * 0.5 {
                    ResizeEdge::TOP
                } else {
                    ResizeEdge::BOTTOM
                };
                let edges = horiz | vert;

                let resize_cursor = match (
                    edges.contains(ResizeEdge::LEFT),
                    edges.contains(ResizeEdge::TOP),
                ) {
                    (true, true) => smithay::input::pointer::CursorIcon::NwResize,
                    (false, true) => smithay::input::pointer::CursorIcon::NeResize,
                    (true, false) => smithay::input::pointer::CursorIcon::SwResize,
                    (false, false) => smithay::input::pointer::CursorIcon::SeResize,
                };
                state.cursor_status =
                    smithay::input::pointer::CursorImageStatus::Named(resize_cursor);
                state.needs_redraw = true;

                if let Some(toplevel) = window.toplevel() {
                    toplevel.with_pending_state(|s| {
                        s.states.set(xdg_toplevel::State::Resizing);
                    });
                    toplevel.send_pending_configure();
                }
                let start_data = PointerGrabStartData {
                    focus: state.surface_under(pos),
                    button,
                    location: pos,
                };
                let grab = ResizeSurfaceGrab::start(
                    start_data,
                    window,
                    edges,
                    Rectangle::new(window_loc, initial_size),
                );
                pointer.set_grab(state, grab, serial, Focus::Clear);
                return;
            }
        } else {
            // Clicking empty desktop canvas or Desktop icons clears app window focus cleanly
            // and gives keyboard focus to the interactive Desktop (`neon-wallpaper`) surface.
            state.focus_window(None, serial);
            if let Some((bg_surface, _, interactivity)) = state.layer_surface_under(
                pos,
                &[
                    smithay::wayland::shell::wlr_layer::Layer::Bottom,
                    smithay::wayland::shell::wlr_layer::Layer::Background,
                ],
            ) {
                if matches!(
                    interactivity,
                    KeyboardInteractivity::OnDemand | KeyboardInteractivity::Exclusive
                ) && let Some(keyboard) = state.seat.get_keyboard()
                {
                    keyboard.set_focus(state, Some(bg_surface.into()), serial);
                }
            } else if button == BTN_RIGHT {
                state.pending_context_menu = Some((
                    pos.x.round() as i32,
                    pos.y.round() as i32,
                    neon_ipc::ContextMenuTarget::Desktop,
                ));
                state.needs_redraw = true;
                return;
            }
        }
    }

    pointer.button(
        state,
        &ButtonEvent {
            button,
            state: button_state,
            serial,
            time: time_msec,
        },
    );
    pointer.frame(state);
}

/// Per-axis payload derived from a backend scroll event before building [`AxisFrame`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerAxisAction {
    pub value: Option<f64>,
    pub v120: Option<i32>,
    pub stop: bool,
    pub relative_direction: smithay::backend::input::AxisRelativeDirection,
}

/// Converts a backend pointer axis event into explicit horizontal/vertical actions.
///
/// Preserves the distinction between `None` (axis absent from this packet) and
/// `Some(0.0)` (finger lifted on an active `AxisSource::Finger` axis) so a pure
/// vertical or horizontal touchpad scroll never emits spurious `axis_stop` events
/// on the orthogonal axis.
pub fn compute_pointer_axis_actions<B: InputBackend>(
    event: &B::PointerAxisEvent,
) -> (Option<PointerAxisAction>, Option<PointerAxisAction>) {
    let source = event.source();
    let per_axis = |axis: Axis| {
        let discrete = event.amount_v120(axis);
        let amount = event
            .amount(axis)
            .or_else(|| discrete.map(|v| v * 15.0 / 120.0));
        match amount {
            Some(val) if val != 0.0 => Some(PointerAxisAction {
                value: Some(val),
                v120: discrete.map(|d| d as i32),
                stop: false,
                relative_direction: event.relative_direction(axis),
            }),
            Some(_) if source == AxisSource::Finger => Some(PointerAxisAction {
                value: None,
                v120: None,
                stop: true,
                relative_direction: event.relative_direction(axis),
            }),
            _ => None,
        }
    };
    (per_axis(Axis::Horizontal), per_axis(Axis::Vertical))
}

fn handle_pointer_axis<B: InputBackend>(state: &mut NeonState, event: B::PointerAxisEvent) {
    let source = event.source();
    let (horiz, vert) = compute_pointer_axis_actions::<B>(&event);
    if horiz.is_none() && vert.is_none() {
        return;
    }

    let mut frame = AxisFrame::new(event.time_msec()).source(source);
    for (axis, action) in [(Axis::Horizontal, horiz), (Axis::Vertical, vert)] {
        let Some(action) = action else {
            continue;
        };
        if let Some(val) = action.value {
            frame = frame
                .value(axis, val)
                .relative_direction(axis, action.relative_direction);
            if let Some(discrete) = action.v120 {
                frame = frame.v120(axis, discrete);
            }
        } else if action.stop {
            frame = frame.stop(axis);
        }
    }

    if let Some(pointer) = state.seat.get_pointer() {
        pointer.axis(state, frame);
        pointer.frame(state);
    }
}

/// Applies configured NEON DE pointer and touchpad settings to a newly attached libinput device.
pub fn apply_libinput_device_config(
    device: &mut smithay::reexports::input::Device,
    cfg: &neon_config::InputConfigData,
) {
    use smithay::reexports::input::{
        AccelProfile as LibinputAccelProfile, ClickMethod as LibinputClickMethod,
        DeviceCapability, ScrollMethod as LibinputScrollMethod, SendEventsMode,
    };

    if !device.has_capability(DeviceCapability::Pointer) {
        return;
    }

    let is_touchpad = device.config_tap_finger_count() > 0
        || device
            .config_scroll_methods()
            .contains(&LibinputScrollMethod::TwoFinger);

    if is_touchpad {
        let send_mode = if cfg.touchpad_enabled {
            SendEventsMode::ENABLED
        } else {
            SendEventsMode::DISABLED
        };
        if cfg.touchpad_enabled
            || device
                .config_send_events_modes()
                .contains(SendEventsMode::DISABLED)
        {
            let _ = device.config_send_events_set_mode(send_mode);
        }

        if device.config_tap_finger_count() > 0 {
            let _ = device.config_tap_set_enabled(cfg.tap_to_click);
        }

        if device.config_dwt_is_available() {
            let _ = device.config_dwt_set_enabled(cfg.disable_while_typing);
        }

        let scroll_methods = device.config_scroll_methods();
        let desired_scroll = if cfg.two_finger_scroll
            && scroll_methods.contains(&LibinputScrollMethod::TwoFinger)
        {
            Some(LibinputScrollMethod::TwoFinger)
        } else if !cfg.two_finger_scroll && scroll_methods.contains(&LibinputScrollMethod::Edge) {
            Some(LibinputScrollMethod::Edge)
        } else if !cfg.two_finger_scroll && scroll_methods.contains(&LibinputScrollMethod::NoScroll)
        {
            Some(LibinputScrollMethod::NoScroll)
        } else {
            None
        };
        if let Some(method) = desired_scroll {
            let _ = device.config_scroll_set_method(method);
        }

        let click_methods = device.config_click_methods();
        let desired_click = match cfg.click_method {
            neon_config::TouchpadClickMethod::Clickfinger => LibinputClickMethod::Clickfinger,
            neon_config::TouchpadClickMethod::ButtonAreas => LibinputClickMethod::ButtonAreas,
        };
        if click_methods.contains(&desired_click) {
            let _ = device.config_click_set_method(desired_click);
        }
    } else if device.config_accel_is_available() {
        let desired_profile = if !cfg.mouse_accel_enabled
            || cfg.mouse_accel_profile == neon_config::AccelProfile::Flat
        {
            LibinputAccelProfile::Flat
        } else {
            LibinputAccelProfile::Adaptive
        };
        if device.config_accel_profiles().contains(&desired_profile) {
            let _ = device.config_accel_set_profile(desired_profile);
        }
    }

    if device.config_scroll_has_natural_scroll() {
        let _ = device.config_scroll_set_natural_scroll_enabled(cfg.natural_scroll);
    }

    if device.config_left_handed_is_available() {
        let _ = device.config_left_handed_set(cfg.left_handed);
    }

    if device.config_accel_is_available() {
        let speed = if is_touchpad {
            cfg.touchpad_speed
        } else {
            cfg.pointer_speed
        };
        let _ = device.config_accel_set_speed(speed.clamp(-1.0, 1.0));
    }
}

fn handle_gesture_swipe_begin<B: InputBackend>(
    state: &mut NeonState,
    event: B::GestureSwipeBeginEvent,
) {
    let fingers = event.fingers();
    if !state.is_locked() && fingers == 3 {
        state.swipe_gesture = crate::state::SwipeGestureState {
            active: true,
            fingers,
            dx: 0.0,
            dy: 0.0,
            triggered: false,
        };
        return;
    }

    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_swipe_begin(
            state,
            &GestureSwipeBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers,
            },
        );
    }
}

fn handle_gesture_swipe_update<B: InputBackend>(
    state: &mut NeonState,
    event: B::GestureSwipeUpdateEvent,
) {
    if state.swipe_gesture.active {
        state.swipe_gesture.dx += event.delta_x();
        state.swipe_gesture.dy += event.delta_y();
        if !state.swipe_gesture.triggered {
            let serial = SERIAL_COUNTER.next_serial();
            if state.swipe_gesture.dx.abs() >= 120.0
                && state.swipe_gesture.dx.abs() > state.swipe_gesture.dy.abs()
            {
                state.swipe_gesture.triggered = true;
                if state.swipe_gesture.dx > 0.0 {
                    state.switch_workspace_prev(serial);
                } else {
                    state.switch_workspace_next(serial);
                }
            } else if state.swipe_gesture.dy <= -90.0 {
                state.swipe_gesture.triggered = true;
                state.set_overview_open(true, serial);
            } else if state.swipe_gesture.dy >= 90.0 {
                state.swipe_gesture.triggered = true;
                state.set_overview_open(false, serial);
            }
        }
        return;
    }

    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_swipe_update(
            state,
            &PointerGestureSwipeUpdateEvent {
                time: event.time_msec(),
                delta: event.delta(),
            },
        );
    }
}

fn handle_gesture_swipe_end<B: InputBackend>(
    state: &mut NeonState,
    event: B::GestureSwipeEndEvent,
) {
    if state.swipe_gesture.active {
        state.swipe_gesture = Default::default();
        return;
    }

    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_swipe_end(
            state,
            &GestureSwipeEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }
}

fn handle_gesture_pinch_begin<B: InputBackend>(
    state: &mut NeonState,
    event: B::GesturePinchBeginEvent,
) {
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_pinch_begin(
            state,
            &GesturePinchBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers: event.fingers(),
            },
        );
    }
}

fn handle_gesture_pinch_update<B: InputBackend>(
    state: &mut NeonState,
    event: B::GesturePinchUpdateEvent,
) {
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_pinch_update(
            state,
            &PointerGesturePinchUpdateEvent {
                time: event.time_msec(),
                delta: event.delta(),
                scale: event.scale(),
                rotation: event.rotation(),
            },
        );
    }
}

fn handle_gesture_pinch_end<B: InputBackend>(
    state: &mut NeonState,
    event: B::GesturePinchEndEvent,
) {
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_pinch_end(
            state,
            &GesturePinchEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }
}

fn handle_gesture_hold_begin<B: InputBackend>(
    state: &mut NeonState,
    event: B::GestureHoldBeginEvent,
) {
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_hold_begin(
            state,
            &GestureHoldBeginEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                fingers: event.fingers(),
            },
        );
    }
}

fn handle_gesture_hold_end<B: InputBackend>(state: &mut NeonState, event: B::GestureHoldEndEvent) {
    if let Some(pointer) = state.seat.get_pointer() {
        pointer.gesture_hold_end(
            state,
            &GestureHoldEndEvent {
                serial: SERIAL_COUNTER.next_serial(),
                time: event.time_msec(),
                cancelled: event.cancelled(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn super_number_row_and_numpad_map_to_workspaces() {
        // Top row 1..9, 0
        for (sym, expected) in [
            (keysyms::KEY_1, 0),
            (keysyms::KEY_2, 1),
            (keysyms::KEY_3, 2),
            (keysyms::KEY_4, 3),
            (keysyms::KEY_5, 4),
            (keysyms::KEY_6, 5),
            (keysyms::KEY_7, 6),
            (keysyms::KEY_8, 7),
            (keysyms::KEY_9, 8),
            (keysyms::KEY_0, 9),
        ] {
            assert_eq!(
                digit_keysym_to_workspace_index(Keysym::from(sym)),
                Some(expected),
                "top row key should map to workspace {expected}"
            );
        }

        // Numpad with NumLock ON
        for (sym, expected) in [
            (keysyms::KEY_KP_1, 0),
            (keysyms::KEY_KP_2, 1),
            (keysyms::KEY_KP_3, 2),
            (keysyms::KEY_KP_4, 3),
            (keysyms::KEY_KP_5, 4),
            (keysyms::KEY_KP_6, 5),
            (keysyms::KEY_KP_7, 6),
            (keysyms::KEY_KP_8, 7),
            (keysyms::KEY_KP_9, 8),
            (keysyms::KEY_KP_0, 9),
        ] {
            assert_eq!(
                digit_keysym_to_workspace_index(Keysym::from(sym)),
                Some(expected),
                "numpad (NumLock ON) key should map to workspace {expected}"
            );
        }

        // Numpad with NumLock OFF
        for (sym, expected) in [
            (keysyms::KEY_KP_End, 0),
            (keysyms::KEY_KP_Down, 1),
            (keysyms::KEY_KP_Page_Down, 2),
            (keysyms::KEY_KP_Left, 3),
            (keysyms::KEY_KP_Begin, 4),
            (keysyms::KEY_KP_Right, 5),
            (keysyms::KEY_KP_Home, 6),
            (keysyms::KEY_KP_Up, 7),
            (keysyms::KEY_KP_Page_Up, 8),
            (keysyms::KEY_KP_Insert, 9),
        ] {
            assert_eq!(
                digit_keysym_to_workspace_index(Keysym::from(sym)),
                Some(expected),
                "numpad (NumLock OFF) key should map to workspace {expected}"
            );
        }

        // Regular arrows & page keys must NOT collide with numpad workspace switching
        for non_ws in [
            keysyms::KEY_Left,
            keysyms::KEY_Right,
            keysyms::KEY_Up,
            keysyms::KEY_Down,
            keysyms::KEY_Page_Up,
            keysyms::KEY_Page_Down,
        ] {
            assert_eq!(digit_keysym_to_workspace_index(Keysym::from(non_ws)), None);
        }
    }

    #[test]
    fn caps_num_and_scroll_lock_trigger_hardware_led_sync_and_ipc_events() {
        use std::{cell::RefCell, rc::Rc};

        let event_loop: smithay::reexports::calloop::EventLoop<NeonState> =
            smithay::reexports::calloop::EventLoop::try_new().unwrap();
        let display: smithay::reexports::wayland_server::Display<NeonState> =
            smithay::reexports::wayland_server::Display::new().unwrap();
        let mut state = NeonState::new(
            &display,
            event_loop.handle(),
            event_loop.get_signal(),
            "neon-led-test".into(),
        );
        let synced_leds = Rc::new(RefCell::new(Vec::new()));
        {
            let log = Rc::clone(&synced_leds);
            state.led_sync_hook = Some(Box::new(move |leds| {
                log.borrow_mut().push(leds);
            }));
        }

        assert_eq!(state.keyboard_locks, neon_ipc::KeyboardLockInfo::default());

        // Toggle Num Lock ON (evdev 69 -> XKB 77)
        inject_key(&mut state, 69 + 8, true);
        inject_key(&mut state, 69 + 8, false);
        assert!(state.keyboard_locks.num_lock);
        assert!(!state.keyboard_locks.caps_lock);

        // Toggle Caps Lock ON (evdev 58 -> XKB 66)
        inject_key(&mut state, 58 + 8, true);
        inject_key(&mut state, 58 + 8, false);
        assert!(state.keyboard_locks.caps_lock);
        assert!(state.keyboard_locks.num_lock);

        // Toggle Caps Lock OFF
        inject_key(&mut state, 58 + 8, true);
        inject_key(&mut state, 58 + 8, false);
        assert!(!state.keyboard_locks.caps_lock);
        assert!(state.keyboard_locks.num_lock);

        // Toggle Scroll Lock ON (XKB default us keymap doesn't assign mod3 to Scroll_Lock unless mapped,
        // so test direct LedState updates for Scroll Lock alongside Caps/Num key toggles).
        state.handle_led_state_changed(smithay::input::keyboard::LedState {
            num: Some(true),
            caps: Some(false),
            scroll: Some(true),
        });
        assert!(state.keyboard_locks.scroll_lock);

        assert_eq!(
            state.pending_keyboard_lock_events,
            vec![
                neon_ipc::KeyboardLockInfo {
                    caps_lock: false,
                    num_lock: true,
                    scroll_lock: false,
                },
                neon_ipc::KeyboardLockInfo {
                    caps_lock: true,
                    num_lock: true,
                    scroll_lock: false,
                },
                neon_ipc::KeyboardLockInfo {
                    caps_lock: false,
                    num_lock: true,
                    scroll_lock: false,
                },
                neon_ipc::KeyboardLockInfo {
                    caps_lock: false,
                    num_lock: true,
                    scroll_lock: true,
                },
            ]
        );
        let leds = synced_leds.borrow();
        assert_eq!(leds.len(), 4);
        assert_eq!(leds[0].num, Some(true));
        assert_eq!(leds[1].caps, Some(true));
        assert_eq!(leds[2].caps, Some(false));
        assert_eq!(leds[3].scroll, Some(true));
    }
}
