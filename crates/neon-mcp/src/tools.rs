//! Typed NEON DE full desktop, screen-vision, input-automation, window, workspace, hardware,
//! clipboard, and application MCP tools.
//!
//! Every tool maps directly onto NEON DE's authenticated IPC (`neon-ipc`) or native Linux
//! Wayland / D-Bus / PipeWire / XDG APIs (`neon-system`, `wl-copy`/`wl-paste`, `tesseract`,
//! `xdg-open`). Zero arbitrary shell execution endpoints exist.

use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use neon_config::{default_config_path, load_or_default};
use neon_ipc::{IpcPayload, IpcRequest, WindowInfo};
use neon_system::{
    SystemAction,
    apps::{InstalledApp, discover_installed_apps},
    execute_system_action,
    notifications::{NotificationUrgency, send_dbus_notification},
    power::read_backlight_percent,
    query_system_snapshot,
};
use serde_json::{Value, json};

use crate::{
    input_map::{
        XKB_KEY_V, XKB_LEFTCTRL, XKB_LEFTSHIFT, XKB_RETURN, base64_encode, char_to_xkb,
        inspect_complete_png, key_name_to_xkb, parse_key_combo, parse_mouse_button,
        parse_tesseract_tsv,
    },
    ipc::NeonBridge,
};

/// Maximum PNG size returned inline as MCP base64 image content (8 MiB).
const MAX_INLINE_PNG_BYTES: usize = 8 * 1024 * 1024;

/// Structured tool result with optional inline PNG image for multimodal MCP hosts.
#[derive(Debug, Clone)]
pub struct ToolCallOutput {
    pub structured: Value,
    pub image_png_base64: Option<String>,
}

impl ToolCallOutput {
    fn json(structured: Value) -> Self {
        Self {
            structured,
            image_png_base64: None,
        }
    }
}

/// Returns the complete MCP `tools/list` schema catalog (43 typed tools).
pub fn list_tool_definitions() -> Vec<Value> {
    vec![
        // --- Inspection & Screen Vision (Read-Only) ---
        tool_def(
            "get_desktop_state",
            "Returns the complete live NEON DE desktop snapshot (windows, workspaces, outputs, appearance, effects, and app drawer state).",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            true,
            false,
            true,
        ),
        tool_def(
            "get_diagnostics",
            "Returns live NEON DE compositor diagnostics (backend, uptime, frames rendered, frame time in microseconds, window/workspace/output counts).",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            true,
            false,
            true,
        ),
        tool_def(
            "list_windows",
            "Lists all open toplevel windows across all desktops with IDs, titles, app IDs, bounds (x, y, width, height), workspace IDs, and focused/minimized/maximized/fullscreen state.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            true,
            false,
            true,
        ),
        tool_def(
            "list_workspaces",
            "Lists all active NEON DE desktops/workspaces (up to 10) with their indices, active state, and member window IDs.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            true,
            false,
            true,
        ),
        tool_def(
            "list_outputs",
            "Lists all connected monitors with logical positions, resolutions, refresh rates, scaling factors, transforms, and primary status.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            true,
            false,
            true,
        ),
        tool_def(
            "get_system_status",
            "Reads live Linux desktop hardware status: Wi-Fi, Bluetooth, PipeWire audio volume/mute/sink, display backlight brightness %, battery & power profile, and MPRIS media playback.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            true,
            false,
            true,
        ),
        tool_def(
            "get_cursor_position",
            "Returns the live logical cursor coordinates (x, y), currently focused window_id, and window_id underneath the cursor.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            true,
            false,
            true,
        ),
        tool_def(
            "take_screenshot",
            "Captures a native hardware-accelerated PNG screenshot of the full desktop, a specific window_id, or a [x, y, width, height] region. Waits for completion and returns both metadata (path, width, height, origin) and the inline PNG image by default so AI vision agents can inspect the live screen directly.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Optional absolute PNG output path (defaults to ~/Pictures/Screenshots)" },
                    "region": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "minItems": 4,
                        "maxItems": 4,
                        "description": "Optional logical crop rectangle [x, y, width, height]"
                    },
                    "window_id": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional window ID from list_windows to crop the screenshot strictly to that window"
                    },
                    "include_image": {
                        "type": "boolean",
                        "description": "Attach the captured PNG inline as MCP image content (default: true)"
                    }
                },
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "read_screen_text",
            "Captures the full desktop, a specific window_id, or a [x, y, width, height] region and runs OCR (Tesseract) to extract all visible text along with exact desktop screen bounding boxes and (center_x, center_y) click coordinates for every line and word.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID to crop OCR to a specific application window" },
                    "region": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "minItems": 4,
                        "maxItems": 4,
                        "description": "Optional logical screen region [x, y, width, height]"
                    },
                    "min_confidence": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 100,
                        "description": "Minimum OCR confidence 0..100 (default: 25)"
                    },
                    "include_words": {
                        "type": "boolean",
                        "description": "Include per-word clickable bounding boxes in addition to lines (default: true)"
                    }
                },
                "additionalProperties": false
            }),
            true,
            false,
            false,
        ),
        // --- Direct Pointer & Mouse Control (Desktop & Inside Any App) ---
        tool_def(
            "mouse_move",
            "Moves the live desktop mouse cursor to logical coordinates (x, y). Pass window_id to interpret (x, y) relative to that window's top-left corner.",
            json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number", "description": "Logical X coordinate (desktop-global, or window-relative if window_id is set)" },
                    "y": { "type": "number", "description": "Logical Y coordinate (desktop-global, or window-relative if window_id is set)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID for window-relative coordinates" },
                    "steps": { "type": "integer", "minimum": 1, "maximum": 60, "description": "Optional interpolation steps for smooth hover motion (default: 1)" },
                    "duration_ms": { "type": "integer", "minimum": 0, "maximum": 2000, "description": "Optional total duration in ms when steps > 1" }
                },
                "required": ["x", "y"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "mouse_click",
            "Clicks inside any application, window, panel, dock, or desktop surface at logical coordinates (x, y) (or current cursor if x/y omitted). Supports left/right/middle/back/forward buttons, single/double/triple clicks, modifier keys (ctrl/shift/alt/super), and window_id-relative coordinates.",
            json!({
                "type": "object",
                "properties": {
                    "x": { "type": "number", "description": "Optional logical X coordinate (uses current cursor if omitted)" },
                    "y": { "type": "number", "description": "Optional logical Y coordinate (uses current cursor if omitted)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID; focuses it and interprets (x, y) relative to its top-left corner" },
                    "button": { "type": "string", "enum": ["left", "right", "middle", "back", "forward"], "description": "Mouse button (default: left)" },
                    "clicks": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Click count: 1=single, 2=double, 3=triple (default: 1)" },
                    "modifiers": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional modifier keys held during click, e.g. [\"ctrl\"] or [\"shift\"]"
                    }
                },
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "mouse_button",
            "Presses (down) or releases (up) a mouse button explicitly for fine-grained drag/hold interactions inside applications.",
            json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["down", "up"], "description": "Whether to press ('down') or release ('up') the button" },
                    "button": { "type": "string", "enum": ["left", "right", "middle", "back", "forward"], "description": "Mouse button (default: left)" },
                    "x": { "type": "number", "description": "Optional logical X coordinate to move to first" },
                    "y": { "type": "number", "description": "Optional logical Y coordinate to move to first" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID for window-relative coordinates" }
                },
                "required": ["action"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "mouse_drag",
            "Performs a smooth mouse drag from (from_x, from_y) to (to_x, to_y) — works for selecting text, moving sliders, drag-and-drop, drawing, or dragging titlebars/windows.",
            json!({
                "type": "object",
                "properties": {
                    "from_x": { "type": "number" },
                    "from_y": { "type": "number" },
                    "to_x": { "type": "number" },
                    "to_y": { "type": "number" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID for window-relative start/end coordinates" },
                    "button": { "type": "string", "enum": ["left", "right", "middle"], "description": "Mouse button to hold during drag (default: left)" },
                    "steps": { "type": "integer", "minimum": 2, "maximum": 60, "description": "Number of intermediate motion steps (default: 14)" },
                    "duration_ms": { "type": "integer", "minimum": 20, "maximum": 3000, "description": "Total drag duration in ms (default: 220)" }
                },
                "required": ["from_x", "from_y", "to_x", "to_y"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "mouse_scroll",
            "Scrolls vertically (dy: positive=down, negative=up) and/or horizontally (dx: positive=right, negative=left) inside any window or desktop surface.",
            json!({
                "type": "object",
                "properties": {
                    "dx": { "type": "number", "description": "Horizontal scroll amount in logical pixels (default: 0; ~15-60 per notch)" },
                    "dy": { "type": "number", "description": "Vertical scroll amount in logical pixels (default: 0; positive=scroll down, negative=scroll up, ~45-180 per notch)" },
                    "x": { "type": "number", "description": "Optional logical X coordinate to hover before scrolling" },
                    "y": { "type": "number", "description": "Optional logical Y coordinate to hover before scrolling" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID for window-relative coordinates" },
                    "steps": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Split scroll into N smooth wheel ticks (default: 3)" }
                },
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        // --- Direct Keyboard Control (Desktop & Inside Any App) ---
        tool_def(
            "type_text",
            "Types text directly into the currently focused application (or focuses window_id first). Injects native compositor keystrokes for US-ASCII text and automatically uses Wayland clipboard paste (Ctrl+V) for non-ASCII Unicode or when via_clipboard=true.",
            json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Text to type (max 4096 chars)" },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID to focus before typing" },
                    "delay_ms": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Inter-key delay in ms for native keystrokes (default: 8)" },
                    "press_enter": { "type": "boolean", "description": "Press Enter/Return after typing (default: false)" },
                    "via_clipboard": { "type": "boolean", "description": "Force paste via Wayland clipboard + Ctrl+V (useful for long text)" },
                    "shift_paste": { "type": "boolean", "description": "Use Ctrl+Shift+V instead of Ctrl+V when pasting into terminals (default: false)" }
                },
                "required": ["text"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "press_key",
            "Presses a single key or simultaneous keyboard shortcut/hotkey (e.g. combo='ctrl+l', combo='ctrl+shift+t', combo='Return', combo='Escape', or keys=['alt', 'F4']). Works inside any app and triggers NEON DE shortcuts.",
            json!({
                "type": "object",
                "properties": {
                    "combo": { "type": "string", "description": "Shortcut string such as 'ctrl+c', 'ctrl+shift+t', 'Return', 'Escape', 'Tab', 'F5', 'super+space'" },
                    "keys": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": 6,
                        "description": "Explicit ordered key list pressed together, e.g. [\"ctrl\", \"l\"]"
                    },
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID to focus before pressing the key(s)" },
                    "repeat": { "type": "integer", "minimum": 1, "maximum": 50, "description": "Repeat count (default: 1)" },
                    "hold_ms": { "type": "integer", "minimum": 5, "maximum": 1000, "description": "Hold duration in ms per press (default: 20)" }
                },
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        // --- Clipboard Control ---
        tool_def(
            "get_clipboard",
            "Reads the current live Wayland desktop clipboard text content.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            true,
            false,
            true,
        ),
        tool_def(
            "set_clipboard",
            "Writes UTF-8 text to the live Wayland desktop clipboard so any application can paste it.",
            json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "UTF-8 text to place on the Wayland clipboard" }
                },
                "required": ["text"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "wait",
            "Pauses cleanly for duration_ms (10..10000 ms) between multi-step UI interactions so apps, dialogs, or pages finish rendering.",
            json!({
                "type": "object",
                "properties": {
                    "duration_ms": { "type": "integer", "minimum": 10, "maximum": 10000, "description": "Duration to wait in milliseconds" }
                },
                "required": ["duration_ms"],
                "additionalProperties": false
            }),
            true,
            false,
            true,
        ),
        // --- Window Control ---
        tool_def(
            "focus_window",
            "Focuses and raises a window by its numeric window_id (automatically switching to its desktop and restoring it if minimized).",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "close_window",
            "Gracefully closes a window by window_id (with Material 3 Expressive / Hyprland popout close animation).",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            true,
            false,
        ),
        tool_def(
            "minimize_window",
            "Minimizes a window smoothly down to the Dock.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "restore_window",
            "Restores a minimized window smoothly up from the Dock and focuses it.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "toggle_maximize_window",
            "Toggles maximized state on a window with smooth Hyprland/M3 spatial spring animation.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "toggle_fullscreen_window",
            "Toggles fullscreen state on a window by window_id.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "toggle_always_on_top",
            "Toggles Always-On-Top pinning for a window by window_id.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "center_window",
            "Centers a window cleanly in the active monitor work area.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "toggle_window_float",
            "Toggles floating vs tiled mode on a window (or the currently focused window if window_id is omitted).",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Optional window ID (defaults to focused window)" }
                },
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "move_resize_window",
            "Moves and/or resizes any window to exact logical coordinates (x, y) and dimensions (width, height), floating it first if needed.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" },
                    "x": { "type": "integer", "description": "Optional target logical X coordinate" },
                    "y": { "type": "integer", "description": "Optional target logical Y coordinate" },
                    "width": { "type": "integer", "minimum": 120, "maximum": 7680, "description": "Optional target logical width" },
                    "height": { "type": "integer", "minimum": 80, "maximum": 4320, "description": "Optional target logical height" }
                },
                "required": ["window_id"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "snap_window",
            "Snaps a window to a screen half, quarter, two-thirds, or third region.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1, "description": "Window ID from list_windows" },
                    "region": {
                        "type": "string",
                        "enum": [
                            "left", "right", "top", "bottom",
                            "top_left", "top_right", "bottom_left", "bottom_right",
                            "left_two_thirds", "right_one_third",
                            "left_third", "center_third", "right_third"
                        ],
                        "description": "Target snap region"
                    }
                },
                "required": ["window_id", "region"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "move_window_to_workspace",
            "Moves a window to another zero-based workspace_index.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1 },
                    "workspace_index": { "type": "integer", "minimum": 0, "maximum": 9 }
                },
                "required": ["window_id", "workspace_index"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        // --- Workspaces & Shell UI ---
        tool_def(
            "switch_workspace",
            "Switches the active desktop to zero-based index (0..9) with smooth horizontal slide animation.",
            json!({
                "type": "object",
                "properties": {
                    "index": { "type": "integer", "minimum": 0, "maximum": 9, "description": "Zero-based desktop index" }
                },
                "required": ["index"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "add_workspace",
            "Creates a new persistent desktop in NEON DE (up to 10 desktops total).",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            false,
            false,
            false,
        ),
        tool_def(
            "remove_workspace",
            "Removes the desktop at zero-based index (keeps at least 1 desktop; relocates any windows safely).",
            json!({
                "type": "object",
                "properties": {
                    "index": { "type": "integer", "minimum": 0, "maximum": 9 }
                },
                "required": ["index"],
                "additionalProperties": false
            }),
            false,
            true,
            false,
        ),
        tool_def(
            "set_app_drawer",
            "Opens or closes the fullscreen blurred NEON DE App Drawer (Launchpad).",
            json!({
                "type": "object",
                "properties": {
                    "open": { "type": "boolean", "description": "true to open, false to close" }
                },
                "required": ["open"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "toggle_shell_ui",
            "Opens or toggles native NEON DE shell overlays: app_drawer, screenshot_ui, clipboard, dynamic_island, or spotlight.",
            json!({
                "type": "object",
                "properties": {
                    "surface": {
                        "type": "string",
                        "enum": ["app_drawer", "screenshot_ui", "clipboard", "dynamic_island", "spotlight"],
                        "description": "Shell UI surface to toggle or open"
                    }
                },
                "required": ["surface"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "lock_session",
            "Locks the NEON DE Wayland session immediately via ext_session_lock_v1.",
            json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            false,
            false,
            true,
        ),
        // --- Appearance, Effects & Displays ---
        tool_def(
            "update_appearance",
            "Updates live NEON DE visual appearance settings (theme, accent color, wallpaper, blur reduction, cursor theme/size, panel/dock transparency).",
            json!({
                "type": "object",
                "properties": {
                    "theme": { "type": "string", "enum": ["neon_dark", "neon_light"] },
                    "accent_color": { "type": "string", "description": "Hex color such as #38BDF8" },
                    "wallpaper": { "type": "string", "description": "Absolute path to wallpaper image" },
                    "reduce_blur": { "type": "boolean" },
                    "blur_strength": { "type": "number", "minimum": 0.0, "maximum": 2.0 },
                    "icon_theme": { "type": "string", "description": "Installed XDG icon theme name (e.g. Papirus, WhiteSur, Adwaita, breeze)" },
                    "cursor_theme": { "type": "string" },
                    "cursor_size": { "type": "integer", "minimum": 16, "maximum": 48 },
                    "dock_transparency": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    "dock_height": { "type": "integer", "minimum": 36, "maximum": 88 },
                    "panel_transparency": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    "panel_visible": { "type": "boolean" },
                    "panel_mode": { "type": "string", "enum": ["top_and_dock", "combined_bottom"] },
                    "dynamic_island_enabled": { "type": "boolean" },
                    "show_clock": { "type": "boolean" },
                    "show_workspaces": { "type": "boolean" },
                    "high_contrast": { "type": "boolean" }
                },
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "update_effects",
            "Updates live NEON DE compositor visual effects and animation speed.",
            json!({
                "type": "object",
                "properties": {
                    "enabled": { "type": "boolean" },
                    "reduced_motion": { "type": "boolean" },
                    "shadows_enabled": { "type": "boolean" },
                    "borders_enabled": { "type": "boolean" },
                    "blur_enabled": { "type": "boolean" },
                    "blur_strength": { "type": "number", "minimum": 0.0, "maximum": 2.0 },
                    "inactive_opacity": { "type": "number", "minimum": 0.4, "maximum": 1.0 },
                    "corner_radius": { "type": "number", "minimum": 0.0, "maximum": 28.0 },
                    "speed_scale": { "type": "number", "minimum": 0.25, "maximum": 4.0 }
                },
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        tool_def(
            "configure_output",
            "Updates live monitor layout, scaling, orientation, or primary selection.",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Output name from list_outputs (e.g. EmbeddedDisplayPort-1)" },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "scale": { "type": "number", "minimum": 0.5, "maximum": 4.0 },
                    "primary": { "type": "boolean" },
                    "transform": {
                        "type": "string",
                        "enum": ["normal", "90", "180", "270", "flipped", "flipped-90", "flipped-180", "flipped-270"]
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
            false,
            false,
            true,
        ),
        // --- Hardware, System & Notifications ---
        tool_def(
            "control_system",
            "Controls live Linux desktop hardware & services: display brightness (5-100%), PipeWire audio volume (0-150%) or mute, Wi-Fi, Bluetooth, UPower profile, and MPRIS media playback.",
            json!({
                "type": "object",
                "properties": {
                    "brightness_percent": { "type": "integer", "minimum": 5, "maximum": 100 },
                    "volume_percent": { "type": "integer", "minimum": 0, "maximum": 150 },
                    "mute": { "type": "string", "enum": ["mute", "unmute", "toggle"] },
                    "wifi_enabled": { "type": "boolean" },
                    "bluetooth_powered": { "type": "boolean" },
                    "power_profile": { "type": "string", "enum": ["power-saver", "balanced", "performance"] },
                    "media_action": { "type": "string", "enum": ["play_pause", "next", "previous"] }
                },
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "send_notification",
            "Displays a native NEON DE desktop notification toast via Freedesktop Notifications D-Bus.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Notification summary/title" },
                    "body": { "type": "string", "description": "Notification body text" },
                    "app_name": { "type": "string", "description": "Optional sender label (default: NEON MCP)" },
                    "urgency": { "type": "string", "enum": ["low", "normal", "critical"] },
                    "timeout_ms": { "type": "integer", "minimum": 1000, "maximum": 30000 }
                },
                "required": ["title", "body"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        // --- Verified XDG Application Discovery, Launch & Open ---
        tool_def(
            "list_apps",
            "Searches installed XDG desktop applications (returns desktop_id, name, comment, categories).",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Optional case-insensitive filter on app name, ID, or description" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Max results (default 40)" }
                },
                "additionalProperties": false
            }),
            true,
            false,
            true,
        ),
        tool_def(
            "launch_app",
            "Launches a verified installed XDG desktop application (by desktop_id or name, e.g. 'org.neonde.settings.desktop', 'firefox', 'Files') inside the live NEON DE session. Supports optional extra CLI args and wait_for_window_ms to return the opened window's ID and geometry.",
            json!({
                "type": "object",
                "properties": {
                    "app": { "type": "string", "description": "Exact desktop_id or installed application name from list_apps" },
                    "args": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional extra arguments (e.g. file paths or URLs) passed safely to the application"
                    },
                    "wait_for_window_ms": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 10000,
                        "description": "Optional timeout in ms to wait for a newly mapped window and return its window_id and bounds"
                    }
                },
                "required": ["app"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
        tool_def(
            "open_url_or_file",
            "Opens a web URL (https://...) or local file/folder path in the user's default desktop application via xdg-open.",
            json!({
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "URL (http/https/mailto) or absolute local file/directory path" }
                },
                "required": ["target"],
                "additionalProperties": false
            }),
            false,
            false,
            false,
        ),
    ]
}

/// Returns MCP `resources/list` definitions.
pub fn list_resource_definitions() -> Vec<Value> {
    vec![
        json!({
            "uri": "neon://desktop/state",
            "name": "NEON DE Live Desktop State",
            "description": "Real-time compositor state: windows, workspaces, outputs, appearance, effects, and overview status.",
            "mimeType": "application/json"
        }),
        json!({
            "uri": "neon://system/status",
            "name": "NEON DE Live System & Hardware Status",
            "description": "Real-time Linux subsystem status: Wi-Fi, Bluetooth, PipeWire audio, backlight brightness, battery, power profile, and MPRIS media.",
            "mimeType": "application/json"
        }),
        json!({
            "uri": "neon://config",
            "name": "NEON DE Persistent Configuration",
            "description": "Current validated ~/.config/neon-de/config.toml settings.",
            "mimeType": "application/json"
        }),
    ]
}

/// Reads a NEON DE MCP resource URI.
pub fn read_resource(uri: &str, bridge: &NeonBridge) -> Result<Value, String> {
    match uri {
        "neon://desktop/state" => dispatch_tool("get_desktop_state", &json!({}), bridge),
        "neon://system/status" => dispatch_tool("get_system_status", &json!({}), bridge),
        "neon://config" => {
            let cfg = load_or_default(&default_config_path());
            serde_json::to_value(&cfg)
                .map_err(|e| format!("failed to serialize NEON DE config: {e}"))
        }
        other => Err(format!("unknown NEON DE resource URI: {other}")),
    }
}

/// Dispatches an MCP `tools/call` invocation and returns structured JSON only.
pub fn dispatch_tool(name: &str, args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    dispatch_tool_output(name, args, bridge).map(|o| o.structured)
}

/// Dispatches an MCP `tools/call` invocation with optional inline PNG image payload.
pub fn dispatch_tool_output(
    name: &str,
    args: &Value,
    bridge: &NeonBridge,
) -> Result<ToolCallOutput, String> {
    match name {
        "take_screenshot" => handle_take_screenshot(args, bridge),
        "read_screen_text" => handle_read_screen_text(args, bridge).map(ToolCallOutput::json),
        "get_cursor_position" => handle_get_cursor(bridge).map(ToolCallOutput::json),
        "mouse_move" => handle_mouse_move(args, bridge).map(ToolCallOutput::json),
        "mouse_click" => handle_mouse_click(args, bridge).map(ToolCallOutput::json),
        "mouse_button" => handle_mouse_button(args, bridge).map(ToolCallOutput::json),
        "mouse_drag" => handle_mouse_drag(args, bridge).map(ToolCallOutput::json),
        "mouse_scroll" => handle_mouse_scroll(args, bridge).map(ToolCallOutput::json),
        "type_text" => handle_type_text(args, bridge).map(ToolCallOutput::json),
        "press_key" => handle_press_key(args, bridge).map(ToolCallOutput::json),
        "get_clipboard" => handle_get_clipboard(bridge).map(ToolCallOutput::json),
        "set_clipboard" => handle_set_clipboard(args, bridge).map(ToolCallOutput::json),
        "wait" => handle_wait(args).map(ToolCallOutput::json),
        "move_resize_window" => handle_move_resize_window(args, bridge).map(ToolCallOutput::json),
        "toggle_fullscreen_window" => {
            let window_id = req_u64(args, "window_id")?;
            bridge.request(IpcRequest::ToggleFullscreenWindow { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "toggled_fullscreen_window_id": window_id }),
            ))
        }
        "toggle_always_on_top" => {
            let window_id = req_u64(args, "window_id")?;
            bridge.request(IpcRequest::ToggleAlwaysOnTop { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "toggled_always_on_top_window_id": window_id }),
            ))
        }
        "center_window" => {
            let window_id = req_u64(args, "window_id")?;
            bridge.request(IpcRequest::CenterWindow { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "centered_window_id": window_id }),
            ))
        }
        "toggle_window_float" => {
            let window_id = args.get("window_id").and_then(Value::as_u64);
            bridge.request(IpcRequest::ToggleWindowFloat { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "window_id": window_id }),
            ))
        }
        "toggle_shell_ui" => handle_toggle_shell_ui(args, bridge).map(ToolCallOutput::json),
        "open_url_or_file" => handle_open_url_or_file(args, bridge).map(ToolCallOutput::json),
        "get_desktop_state" => match bridge.request(IpcRequest::GetState)? {
            IpcPayload::State { snapshot } => to_json(snapshot).map(ToolCallOutput::json),
            other => to_json(other).map(ToolCallOutput::json),
        },
        "get_diagnostics" => match bridge.request(IpcRequest::GetDiagnostics)? {
            IpcPayload::Diagnostics { diagnostics } => {
                to_json(diagnostics).map(ToolCallOutput::json)
            }
            other => to_json(other).map(ToolCallOutput::json),
        },
        "list_windows" => match bridge.request(IpcRequest::GetWindows)? {
            IpcPayload::Windows { windows } => Ok(ToolCallOutput::json(json!({
                "count": windows.len(),
                "windows": windows,
            }))),
            other => to_json(other).map(ToolCallOutput::json),
        },
        "list_workspaces" => match bridge.request(IpcRequest::GetWorkspaces)? {
            IpcPayload::Workspaces { workspaces } => Ok(ToolCallOutput::json(json!({
                "count": workspaces.len(),
                "max_workspaces": 10,
                "workspaces": workspaces,
            }))),
            other => to_json(other).map(ToolCallOutput::json),
        },
        "list_outputs" => match bridge.request(IpcRequest::GetOutputs)? {
            IpcPayload::Outputs { outputs } => Ok(ToolCallOutput::json(json!({
                "count": outputs.len(),
                "outputs": outputs,
            }))),
            other => to_json(other).map(ToolCallOutput::json),
        },
        "get_system_status" => {
            let snap = query_system_snapshot();
            let brightness = read_backlight_percent();
            Ok(ToolCallOutput::json(json!({
                "brightness_percent": brightness,
                "network": snap.network,
                "bluetooth": snap.bluetooth,
                "audio": snap.audio,
                "power": snap.power,
                "media": snap.media,
                "notifications": snap.notifications,
            })))
        }
        "focus_window" => {
            let window_id = req_u64(args, "window_id")?;
            bridge.request(IpcRequest::FocusWindow { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "focused_window_id": window_id }),
            ))
        }
        "close_window" => {
            let window_id = req_u64(args, "window_id")?;
            bridge.request(IpcRequest::CloseWindow { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "closing_window_id": window_id }),
            ))
        }
        "minimize_window" => {
            let window_id = req_u64(args, "window_id")?;
            bridge.request(IpcRequest::MinimizeWindow { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "minimized_window_id": window_id }),
            ))
        }
        "restore_window" => {
            let window_id = req_u64(args, "window_id")?;
            bridge.request(IpcRequest::RestoreWindow { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "restored_window_id": window_id }),
            ))
        }
        "toggle_maximize_window" => {
            let window_id = req_u64(args, "window_id")?;
            bridge.request(IpcRequest::ToggleMaximizeWindow { window_id })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "toggled_maximize_window_id": window_id }),
            ))
        }
        "snap_window" => {
            let window_id = req_u64(args, "window_id")?;
            let region = req_str(args, "region")?.to_string();
            bridge.request(IpcRequest::SnapWindow {
                window_id,
                region: region.clone(),
            })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "window_id": window_id, "region": region }),
            ))
        }
        "move_window_to_workspace" => {
            let window_id = req_u64(args, "window_id")?;
            let workspace_index = req_usize(args, "workspace_index")?;
            bridge.request(IpcRequest::MoveWindowToWorkspace {
                window_id,
                workspace_index,
            })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "window_id": window_id, "workspace_index": workspace_index }),
            ))
        }
        "switch_workspace" => {
            let index = req_usize(args, "index")?;
            bridge.request(IpcRequest::SwitchWorkspace { index })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "active_workspace_index": index }),
            ))
        }
        "add_workspace" => {
            bridge.request(IpcRequest::AddWorkspace)?;
            let workspaces = match bridge.request(IpcRequest::GetWorkspaces) {
                Ok(IpcPayload::Workspaces { workspaces }) => Some(workspaces),
                _ => None,
            };
            Ok(ToolCallOutput::json(json!({
                "ok": true,
                "count": workspaces.as_ref().map(Vec::len),
                "workspaces": workspaces,
            })))
        }
        "remove_workspace" => {
            let index = req_usize(args, "index")?;
            bridge.request(IpcRequest::RemoveWorkspace { index })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "removed_workspace_index": index }),
            ))
        }
        "set_app_drawer" => {
            let open = args
                .get("open")
                .and_then(Value::as_bool)
                .ok_or_else(|| "missing required boolean parameter: open".to_string())?;
            bridge.request(IpcRequest::SetOverview { open })?;
            Ok(ToolCallOutput::json(
                json!({ "ok": true, "app_drawer_open": open }),
            ))
        }
        "lock_session" => {
            bridge.request(IpcRequest::LockSession)?;
            Ok(ToolCallOutput::json(json!({ "ok": true, "locked": true })))
        }
        "update_appearance" => {
            let req = IpcRequest::from(neon_ipc::AppearanceUpdate {
                theme: opt_str(args, "theme"),
                accent_color: opt_str(args, "accent_color"),
                dock_transparency: opt_f32(args, "dock_transparency"),
                dock_auto_hide: opt_bool(args, "dock_auto_hide"),
                dock_smart_hide: opt_bool(args, "dock_smart_hide"),
                dock_position: opt_str(args, "dock_position"),
                dock_icon_size: opt_u32(args, "dock_icon_size"),
                dock_height: opt_u32(args, "dock_height"),
                dock_magnification: opt_bool(args, "dock_magnification"),
                dock_magnification_scale: opt_f32(args, "dock_magnification_scale"),
                panel_transparency: opt_f32(args, "panel_transparency"),
                panel_visible: opt_bool(args, "panel_visible"),
                panel_smart_hide: opt_bool(args, "panel_smart_hide"),
                panel_mode: opt_str(args, "panel_mode"),
                dynamic_island_enabled: opt_bool(args, "dynamic_island_enabled"),
                show_clock: opt_bool(args, "show_clock"),
                clock_24h: opt_bool(args, "clock_24h"),
                show_workspaces: opt_bool(args, "show_workspaces"),
                show_desktop_icons: opt_bool(args, "show_desktop_icons"),
                high_contrast: opt_bool(args, "high_contrast"),
                wallpaper: opt_str(args, "wallpaper"),
                reduce_blur: opt_bool(args, "reduce_blur"),
                blur_strength: opt_f32(args, "blur_strength"),
                icon_theme: opt_str(args, "icon_theme"),
                cursor_theme: opt_str(args, "cursor_theme"),
                cursor_size: opt_u32(args, "cursor_size"),
                ..Default::default()
            });
            match bridge.request(req)? {
                IpcPayload::Appearance { appearance } => Ok(ToolCallOutput::json(
                    json!({ "ok": true, "appearance": appearance }),
                )),
                other => to_json(other).map(ToolCallOutput::json),
            }
        }
        "update_effects" => {
            let req = IpcRequest::UpdateEffects {
                enabled: opt_bool(args, "enabled"),
                reduced_motion: opt_bool(args, "reduced_motion"),
                shadows_enabled: opt_bool(args, "shadows_enabled"),
                borders_enabled: opt_bool(args, "borders_enabled"),
                blur_enabled: opt_bool(args, "blur_enabled"),
                blur_strength: opt_f32(args, "blur_strength"),
                inactive_opacity: opt_f32(args, "inactive_opacity"),
                corner_radius: opt_f32(args, "corner_radius"),
                speed_scale: opt_f64(args, "speed_scale"),
                open_animation: opt_bool(args, "open_animation"),
                close_animation: opt_bool(args, "close_animation"),
                minimize_animation: opt_bool(args, "minimize_animation"),
                maximize_animation: opt_bool(args, "maximize_animation"),
                workspace_animation: opt_bool(args, "workspace_animation"),
                overview_animation: opt_bool(args, "overview_animation"),
                dock_animation: opt_bool(args, "dock_animation"),
            };
            match bridge.request(req)? {
                IpcPayload::Effects { effects } => Ok(ToolCallOutput::json(
                    json!({ "ok": true, "effects": effects }),
                )),
                other => to_json(other).map(ToolCallOutput::json),
            }
        }
        "configure_output" => {
            let name = req_str(args, "name")?.to_string();
            let req = IpcRequest::ConfigureOutput {
                name,
                x: opt_i32(args, "x"),
                y: opt_i32(args, "y"),
                scale: opt_f64(args, "scale"),
                primary: opt_bool(args, "primary"),
                transform: opt_str(args, "transform"),
                refresh_mhz: opt_i32(args, "refresh_mhz"),
            };
            match bridge.request(req)? {
                IpcPayload::Outputs { outputs } => Ok(ToolCallOutput::json(
                    json!({ "ok": true, "outputs": outputs }),
                )),
                other => to_json(other).map(ToolCallOutput::json),
            }
        }
        "control_system" => handle_control_system(args).map(ToolCallOutput::json),
        "send_notification" => handle_send_notification(args).map(ToolCallOutput::json),
        "list_apps" => handle_list_apps(args).map(ToolCallOutput::json),
        "launch_app" => handle_launch_app(args, bridge).map(ToolCallOutput::json),
        other => Err(format!("unknown MCP tool: {other}")),
    }
}

fn find_window(bridge: &NeonBridge, window_id: u64) -> Result<WindowInfo, String> {
    match bridge.request(IpcRequest::GetWindows)? {
        IpcPayload::Windows { windows } => windows
            .into_iter()
            .find(|w| w.id == window_id)
            .ok_or_else(|| format!("window {window_id} does not exist")),
        other => Err(format!("unexpected GetWindows payload: {other:?}")),
    }
}

fn resolve_coords(
    bridge: &NeonBridge,
    x: f64,
    y: f64,
    window_id: Option<u64>,
) -> Result<(f64, f64), String> {
    if let Some(wid) = window_id {
        let win = find_window(bridge, wid)?;
        Ok((win.x as f64 + x, win.y as f64 + y))
    } else {
        Ok((x, y))
    }
}

fn parse_optional_region(args: &Value) -> Result<Option<[i32; 4]>, String> {
    match args.get("region") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) if arr.len() == 4 => {
            let mut vals = [0i32; 4];
            for (i, item) in arr.iter().enumerate() {
                vals[i] = item
                    .as_i64()
                    .ok_or_else(|| "region elements must be integers".to_string())?
                    as i32;
            }
            if vals[2] <= 0 || vals[3] <= 0 {
                return Err("region width and height must be positive".to_string());
            }
            Ok(Some(vals))
        }
        _ => Err("region must be a 4-integer array [x, y, width, height]".to_string()),
    }
}

fn wait_for_complete_png(path: &Path, timeout: Duration) -> Option<(Vec<u8>, u32, u32)> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(bytes) = fs::read(path)
            && let Some((w, h)) = inspect_complete_png(&bytes)
        {
            return Some((bytes, w, h));
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn map_input_ipc_error(err: String) -> String {
    if err.contains("unknown variant") || err.contains("invalid_request") {
        format!(
            "{err}. Native input injection requires the newly installed neon-compositor — log out and log back into NEON DE to activate it."
        )
    } else {
        err
    }
}

fn handle_take_screenshot(args: &Value, bridge: &NeonBridge) -> Result<ToolCallOutput, String> {
    let path = args.get("path").and_then(Value::as_str).map(String::from);
    if let Some(ref p) = path
        && (p.contains("..") || !Path::new(p).is_absolute())
    {
        return Err("screenshot path must be an absolute path without '..'".to_string());
    }
    let window_id = args.get("window_id").and_then(Value::as_u64);
    let mut region = parse_optional_region(args)?;
    if let Some(wid) = window_id
        && region.is_none()
    {
        let win = find_window(bridge, wid)?;
        if win.width > 0 && win.height > 0 {
            region = Some([win.x.max(0), win.y.max(0), win.width, win.height]);
        }
    }
    let include_image = opt_bool(args, "include_image").unwrap_or(true);

    let saved_path = match bridge.request(IpcRequest::TakeScreenshot { path, region })? {
        IpcPayload::Screenshot { path } => path,
        other => return to_json(other).map(ToolCallOutput::json),
    };

    let (origin_x, origin_y) = region.map(|r| (r[0], r[1])).unwrap_or((0, 0));
    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut image_png_base64: Option<String> = None;
    let mut image_included = false;

    if let Some((bytes, w, h)) =
        wait_for_complete_png(Path::new(&saved_path), Duration::from_millis(1600))
    {
        width = Some(w);
        height = Some(h);
        if include_image && bytes.len() <= MAX_INLINE_PNG_BYTES {
            image_png_base64 = Some(base64_encode(&bytes));
            image_included = true;
        }
    }

    Ok(ToolCallOutput {
        structured: json!({
            "ok": true,
            "path": saved_path,
            "width": width,
            "height": height,
            "origin_x": origin_x,
            "origin_y": origin_y,
            "window_id": window_id,
            "image_included": image_included,
        }),
        image_png_base64,
    })
}

fn handle_read_screen_text(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let window_id = args.get("window_id").and_then(Value::as_u64);
    let mut region = parse_optional_region(args)?;
    if let Some(wid) = window_id
        && region.is_none()
    {
        let win = find_window(bridge, wid)?;
        if win.width > 0 && win.height > 0 {
            region = Some([win.x.max(0), win.y.max(0), win.width, win.height]);
        }
    }
    let min_conf = opt_i32(args, "min_confidence").unwrap_or(25).clamp(0, 100);
    let include_words = opt_bool(args, "include_words").unwrap_or(true);

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = std::env::temp_dir().join(format!(
        "neon-mcp-ocr-{}-{stamp}.png",
        std::process::id()
    ));
    let tmp_str = tmp_path.to_string_lossy().into_owned();

    let saved = match bridge.request(IpcRequest::TakeScreenshot {
        path: Some(tmp_str),
        region,
    })? {
        IpcPayload::Screenshot { path } => PathBuf::from(path),
        other => return Err(format!("unexpected screenshot payload: {other:?}")),
    };

    let png_ready = wait_for_complete_png(&saved, Duration::from_millis(1800));
    if png_ready.is_none() {
        let _ = fs::remove_file(&saved);
        return Err("timed out waiting for compositor screenshot before OCR".to_string());
    }
    let (_, width, height) = png_ready.unwrap();

    let output = Command::new("tesseract")
        .arg(&saved)
        .arg("stdout")
        .arg("--psm")
        .arg("3")
        .arg("tsv")
        .output();
    let _ = fs::remove_file(&saved);

    let output = output.map_err(|e| {
        format!("failed to run tesseract OCR (install tesseract-ocr package): {e}")
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("tesseract OCR failed: {}", stderr.trim()));
    }
    let tsv = String::from_utf8_lossy(&output.stdout);
    let (origin_x, origin_y) = region.map(|r| (r[0], r[1])).unwrap_or((0, 0));
    let parsed = parse_tesseract_tsv(&tsv, origin_x, origin_y, min_conf);

    Ok(json!({
        "ok": true,
        "origin_x": origin_x,
        "origin_y": origin_y,
        "width": width,
        "height": height,
        "window_id": window_id,
        "text": parsed.text,
        "line_count": parsed.lines.len(),
        "lines": parsed.lines,
        "word_count": parsed.words.len(),
        "words": if include_words { Some(parsed.words) } else { None },
    }))
}

fn handle_get_cursor(bridge: &NeonBridge) -> Result<Value, String> {
    match bridge
        .request(IpcRequest::GetPointer)
        .map_err(map_input_ipc_error)?
    {
        IpcPayload::Pointer {
            x,
            y,
            focused_window_id,
            window_under_id,
        } => Ok(json!({
            "ok": true,
            "x": x,
            "y": y,
            "focused_window_id": focused_window_id,
            "window_under_id": window_under_id,
        })),
        other => to_json(other),
    }
}

fn handle_mouse_move(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let raw_x = req_f64(args, "x")?;
    let raw_y = req_f64(args, "y")?;
    let window_id = args.get("window_id").and_then(Value::as_u64);
    let (tx, ty) = resolve_coords(bridge, raw_x, raw_y, window_id)?;
    let steps = opt_u32(args, "steps").unwrap_or(1).clamp(1, 60);
    let duration_ms = opt_u32(args, "duration_ms").unwrap_or(0).clamp(0, 2000);

    let mut last_payload = None;
    if steps > 1 {
        let (sx, sy) = match bridge.request(IpcRequest::GetPointer) {
            Ok(IpcPayload::Pointer { x, y, .. }) => (x, y),
            _ => (tx, ty),
        };
        let step_sleep = if duration_ms > 0 {
            Duration::from_millis(u64::from(duration_ms) / u64::from(steps))
        } else {
            Duration::from_millis(6)
        };
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            let px = sx + (tx - sx) * t;
            let py = sy + (ty - sy) * t;
            last_payload = Some(
                bridge
                    .request(IpcRequest::InjectPointerMove { x: px, y: py })
                    .map_err(map_input_ipc_error)?,
            );
            if i < steps && !step_sleep.is_zero() {
                thread::sleep(step_sleep);
            }
        }
    } else {
        last_payload = Some(
            bridge
                .request(IpcRequest::InjectPointerMove { x: tx, y: ty })
                .map_err(map_input_ipc_error)?,
        );
    }

    match last_payload {
        Some(IpcPayload::Pointer {
            x,
            y,
            focused_window_id,
            window_under_id,
        }) => Ok(json!({
            "ok": true,
            "x": x,
            "y": y,
            "focused_window_id": focused_window_id,
            "window_under_id": window_under_id,
        })),
        _ => Ok(json!({ "ok": true, "x": tx, "y": ty })),
    }
}

fn handle_mouse_click(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let window_id = args.get("window_id").and_then(Value::as_u64);
    let button_name = opt_str(args, "button").unwrap_or_else(|| "left".to_string());
    let button = parse_mouse_button(&button_name)?;
    let clicks = opt_u32(args, "clicks").unwrap_or(1).clamp(1, 3);

    if let Some(wid) = window_id {
        bridge.request(IpcRequest::FocusWindow { window_id: wid })?;
        thread::sleep(Duration::from_millis(35));
    }

    let coords = match (opt_f64(args, "x"), opt_f64(args, "y")) {
        (Some(rx), Some(ry)) => Some(resolve_coords(bridge, rx, ry, window_id)?),
        (None, None) => None,
        _ => return Err("provide both x and y, or omit both to click at current cursor".to_string()),
    };

    let mut mod_codes: Vec<u32> = Vec::new();
    if let Some(Value::Array(mods)) = args.get("modifiers") {
        for m in mods {
            let s = m
                .as_str()
                .ok_or_else(|| "modifiers entries must be strings".to_string())?;
            mod_codes.push(key_name_to_xkb(s)?);
        }
    }

    // Press any modifiers cleanly and ALWAYS release them in reverse order.
    let mut pressed_mods: Vec<u32> = Vec::new();
    let click_result: Result<Option<IpcPayload>, String> = (|| {
        for &kc in &mod_codes {
            bridge
                .request(IpcRequest::InjectKey {
                    keycode: kc,
                    pressed: true,
                })
                .map_err(map_input_ipc_error)?;
            pressed_mods.push(kc);
        }
        if !pressed_mods.is_empty() {
            thread::sleep(Duration::from_millis(12));
        }

        let (mx, my) = match coords {
            Some((x, y)) => (Some(x), Some(y)),
            None => (None, None),
        };
        let mut last = None;
        for c in 0..clicks {
            bridge
                .request(IpcRequest::InjectPointerButton {
                    x: if c == 0 { mx } else { None },
                    y: if c == 0 { my } else { None },
                    button,
                    pressed: true,
                })
                .map_err(map_input_ipc_error)?;
            thread::sleep(Duration::from_millis(22));
            last = Some(
                bridge
                    .request(IpcRequest::InjectPointerButton {
                        x: None,
                        y: None,
                        button,
                        pressed: false,
                    })
                    .map_err(map_input_ipc_error)?,
            );
            if c + 1 < clicks {
                thread::sleep(Duration::from_millis(55));
            }
        }
        Ok(last)
    })();

    for &kc in pressed_mods.iter().rev() {
        let _ = bridge.request(IpcRequest::InjectKey {
            keycode: kc,
            pressed: false,
        });
    }

    let last = click_result?;
    match last {
        Some(IpcPayload::Pointer {
            x,
            y,
            focused_window_id,
            window_under_id,
        }) => Ok(json!({
            "ok": true,
            "x": x,
            "y": y,
            "button": button_name,
            "clicks": clicks,
            "focused_window_id": focused_window_id,
            "window_under_id": window_under_id,
        })),
        _ => Ok(json!({
            "ok": true,
            "button": button_name,
            "clicks": clicks,
        })),
    }
}

fn handle_mouse_button(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let action = req_str(args, "action")?;
    let pressed = match action {
        "down" => true,
        "up" => false,
        other => return Err(format!("invalid mouse_button action '{other}' (expected down or up)")),
    };
    let button_name = opt_str(args, "button").unwrap_or_else(|| "left".to_string());
    let button = parse_mouse_button(&button_name)?;
    let window_id = args.get("window_id").and_then(Value::as_u64);
    let (mx, my) = match (opt_f64(args, "x"), opt_f64(args, "y")) {
        (Some(rx), Some(ry)) => {
            let (gx, gy) = resolve_coords(bridge, rx, ry, window_id)?;
            (Some(gx), Some(gy))
        }
        (None, None) => (None, None),
        _ => return Err("provide both x and y, or omit both".to_string()),
    };

    match bridge
        .request(IpcRequest::InjectPointerButton {
            x: mx,
            y: my,
            button,
            pressed,
        })
        .map_err(map_input_ipc_error)?
    {
        IpcPayload::Pointer {
            x,
            y,
            focused_window_id,
            window_under_id,
        } => Ok(json!({
            "ok": true,
            "action": action,
            "button": button_name,
            "x": x,
            "y": y,
            "focused_window_id": focused_window_id,
            "window_under_id": window_under_id,
        })),
        other => to_json(other),
    }
}

fn handle_mouse_drag(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let window_id = args.get("window_id").and_then(Value::as_u64);
    let (sx, sy) = resolve_coords(
        bridge,
        req_f64(args, "from_x")?,
        req_f64(args, "from_y")?,
        window_id,
    )?;
    let (ex, ey) = resolve_coords(
        bridge,
        req_f64(args, "to_x")?,
        req_f64(args, "to_y")?,
        window_id,
    )?;
    let button_name = opt_str(args, "button").unwrap_or_else(|| "left".to_string());
    let button = parse_mouse_button(&button_name)?;
    let steps = opt_u32(args, "steps").unwrap_or(14).clamp(2, 60);
    let duration_ms = opt_u32(args, "duration_ms").unwrap_or(220).clamp(20, 3000);
    let step_delay = Duration::from_millis((u64::from(duration_ms) / u64::from(steps)).max(4));

    bridge
        .request(IpcRequest::InjectPointerMove { x: sx, y: sy })
        .map_err(map_input_ipc_error)?;
    thread::sleep(Duration::from_millis(15));
    bridge
        .request(IpcRequest::InjectPointerButton {
            x: Some(sx),
            y: Some(sy),
            button,
            pressed: true,
        })
        .map_err(map_input_ipc_error)?;

    let drag_res: Result<(), String> = (|| {
        for i in 1..=steps {
            let t = f64::from(i) / f64::from(steps);
            let px = sx + (ex - sx) * t;
            let py = sy + (ey - sy) * t;
            bridge
                .request(IpcRequest::InjectPointerMove { x: px, y: py })
                .map_err(map_input_ipc_error)?;
            thread::sleep(step_delay);
        }
        Ok(())
    })();

    // Always release mouse button even if an intermediate motion step fails.
    let release_res = bridge
        .request(IpcRequest::InjectPointerButton {
            x: Some(ex),
            y: Some(ey),
            button,
            pressed: false,
        })
        .map_err(map_input_ipc_error);

    drag_res?;
    release_res?;
    Ok(json!({
        "ok": true,
        "button": button_name,
        "from_x": sx,
        "from_y": sy,
        "to_x": ex,
        "to_y": ey,
        "steps": steps,
    }))
}

fn handle_mouse_scroll(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let dx = opt_f64(args, "dx").unwrap_or(0.0);
    let dy = opt_f64(args, "dy").unwrap_or(0.0);
    if dx.abs() < 1e-4 && dy.abs() < 1e-4 {
        return Err("provide non-zero dx and/or dy scroll amount".to_string());
    }
    let window_id = args.get("window_id").and_then(Value::as_u64);
    let coords = match (opt_f64(args, "x"), opt_f64(args, "y")) {
        (Some(rx), Some(ry)) => Some(resolve_coords(bridge, rx, ry, window_id)?),
        (None, None) => None,
        _ => return Err("provide both x and y, or omit both".to_string()),
    };
    let steps = opt_u32(args, "steps").unwrap_or(3).clamp(1, 20);
    let step_dx = dx / f64::from(steps);
    let step_dy = dy / f64::from(steps);

    let (mx, my) = match coords {
        Some((x, y)) => (Some(x), Some(y)),
        None => (None, None),
    };
    let mut last = None;
    for i in 0..steps {
        last = Some(
            bridge
                .request(IpcRequest::InjectPointerScroll {
                    x: if i == 0 { mx } else { None },
                    y: if i == 0 { my } else { None },
                    dx: step_dx,
                    dy: step_dy,
                })
                .map_err(map_input_ipc_error)?,
        );
        if i + 1 < steps {
            thread::sleep(Duration::from_millis(16));
        }
    }

    match last {
        Some(IpcPayload::Pointer { x, y, .. }) => {
            Ok(json!({ "ok": true, "x": x, "y": y, "dx": dx, "dy": dy }))
        }
        _ => Ok(json!({ "ok": true, "dx": dx, "dy": dy })),
    }
}

fn tap_key_combo(bridge: &NeonBridge, keycodes: &[u32], hold_ms: u64) -> Result<(), String> {
    let mut pressed = Vec::with_capacity(keycodes.len());
    let res: Result<(), String> = (|| {
        for &kc in keycodes {
            bridge
                .request(IpcRequest::InjectKey {
                    keycode: kc,
                    pressed: true,
                })
                .map_err(map_input_ipc_error)?;
            pressed.push(kc);
            thread::sleep(Duration::from_millis(6));
        }
        thread::sleep(Duration::from_millis(hold_ms));
        Ok(())
    })();
    for &kc in pressed.iter().rev() {
        let _ = bridge.request(IpcRequest::InjectKey {
            keycode: kc,
            pressed: false,
        });
        thread::sleep(Duration::from_millis(4));
    }
    res
}

fn handle_type_text(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let text = req_str(args, "text")?;
    if text.len() > 4096 {
        return Err("text length exceeds maximum 4096 bytes per call".to_string());
    }
    let window_id = args.get("window_id").and_then(Value::as_u64);
    let delay_ms = opt_u32(args, "delay_ms").unwrap_or(8).clamp(0, 100) as u64;
    let press_enter = opt_bool(args, "press_enter").unwrap_or(false);
    let force_clipboard = opt_bool(args, "via_clipboard").unwrap_or(false);
    let shift_paste = opt_bool(args, "shift_paste").unwrap_or(false);

    if let Some(wid) = window_id {
        bridge.request(IpcRequest::FocusWindow { window_id: wid })?;
        thread::sleep(Duration::from_millis(40));
    }

    let all_ascii_mappable = text.chars().all(|c| char_to_xkb(c).is_some());
    let method = if force_clipboard || !all_ascii_mappable {
        write_wayland_clipboard(bridge, text)?;
        thread::sleep(Duration::from_millis(30));
        if shift_paste {
            tap_key_combo(bridge, &[XKB_LEFTCTRL, XKB_LEFTSHIFT, XKB_KEY_V], 20)?;
        } else {
            tap_key_combo(bridge, &[XKB_LEFTCTRL, XKB_KEY_V], 20)?;
        }
        "clipboard_paste"
    } else {
        for ch in text.chars() {
            let Some((kc, shift)) = char_to_xkb(ch) else {
                continue;
            };
            if shift {
                tap_key_combo(bridge, &[XKB_LEFTSHIFT, kc], 10)?;
            } else {
                tap_key_combo(bridge, &[kc], 10)?;
            }
            if delay_ms > 0 {
                thread::sleep(Duration::from_millis(delay_ms));
            }
        }
        "native_keystrokes"
    };

    if press_enter {
        thread::sleep(Duration::from_millis(16));
        tap_key_combo(bridge, &[XKB_RETURN], 18)?;
    }

    Ok(json!({
        "ok": true,
        "chars_typed": text.chars().count(),
        "method": method,
        "pressed_enter": press_enter,
    }))
}

fn handle_press_key(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let key_names: Vec<String> = if let Some(Value::Array(arr)) = args.get("keys") {
        if arr.is_empty() || arr.len() > 6 {
            return Err("keys must contain between 1 and 6 key names".to_string());
        }
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let s = item
                .as_str()
                .ok_or_else(|| "every entry in keys must be a string".to_string())?;
            out.push(s.to_string());
        }
        out
    } else if let Some(combo) = opt_str(args, "combo") {
        parse_key_combo(&combo)?
    } else {
        return Err("provide either 'combo' (e.g. 'ctrl+l') or 'keys' (e.g. ['ctrl', 'l'])".to_string());
    };

    let mut keycodes = Vec::with_capacity(key_names.len());
    for name in &key_names {
        keycodes.push(key_name_to_xkb(name)?);
    }

    let window_id = args.get("window_id").and_then(Value::as_u64);
    let repeat = opt_u32(args, "repeat").unwrap_or(1).clamp(1, 50);
    let hold_ms = opt_u32(args, "hold_ms").unwrap_or(20).clamp(5, 1000) as u64;

    if let Some(wid) = window_id {
        bridge.request(IpcRequest::FocusWindow { window_id: wid })?;
        thread::sleep(Duration::from_millis(40));
    }

    for i in 0..repeat {
        tap_key_combo(bridge, &keycodes, hold_ms)?;
        if i + 1 < repeat {
            thread::sleep(Duration::from_millis(35));
        }
    }

    Ok(json!({
        "ok": true,
        "keys": key_names,
        "keycodes": keycodes,
        "repeat": repeat,
    }))
}

fn apply_session_env(cmd: &mut Command, bridge: &NeonBridge) {
    if let Ok(sock) = bridge.resolve_socket_path() {
        cmd.env("NEON_IPC_SOCKET", &sock);
        if let Some(wl) = NeonBridge::infer_wayland_display(&sock) {
            cmd.env("WAYLAND_DISPLAY", wl);
        }
    }
    if let Ok(IpcPayload::State { snapshot }) = bridge.request(IpcRequest::GetState) {
        if let Some(ref disp) = snapshot.xwayland_display {
            cmd.env("DISPLAY", disp);
        }
        if let Some(ref ct) = snapshot.appearance.cursor_theme {
            cmd.env("XCURSOR_THEME", ct);
        }
        if let Some(cs) = snapshot.appearance.cursor_size {
            cmd.env("XCURSOR_SIZE", cs.to_string());
        }
    }
}

fn write_wayland_clipboard(bridge: &NeonBridge, text: &str) -> Result<(), String> {
    let mut cmd = Command::new("wl-copy");
    apply_session_env(&mut cmd, bridge);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn wl-copy (install wl-clipboard): {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|e| format!("failed writing text to wl-copy: {e}"))?;
    }
    let status = child
        .wait()
        .map_err(|e| format!("failed waiting for wl-copy: {e}"))?;
    if !status.success() {
        return Err(format!("wl-copy exited with status {status}"));
    }
    Ok(())
}

fn handle_get_clipboard(bridge: &NeonBridge) -> Result<Value, String> {
    let mut cmd = Command::new("wl-paste");
    cmd.arg("--no-newline");
    apply_session_env(&mut cmd, bridge);
    let out = cmd
        .output()
        .map_err(|e| format!("failed to execute wl-paste (install wl-clipboard): {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if stderr.contains("Nothing is copied") || stderr.contains("No selection") {
            return Ok(json!({ "ok": true, "text": "", "empty": true }));
        }
        return Err(format!("wl-paste failed: {stderr}"));
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Ok(json!({ "ok": true, "empty": text.is_empty(), "text": text }))
}

fn handle_set_clipboard(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let text = req_str(args, "text")?;
    write_wayland_clipboard(bridge, text)?;
    Ok(json!({ "ok": true, "bytes": text.len() }))
}

fn handle_wait(args: &Value) -> Result<Value, String> {
    let ms = req_u64(args, "duration_ms")?.clamp(10, 10_000);
    thread::sleep(Duration::from_millis(ms));
    Ok(json!({ "ok": true, "waited_ms": ms }))
}

fn handle_move_resize_window(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let window_id = req_u64(args, "window_id")?;
    let x = opt_i32(args, "x");
    let y = opt_i32(args, "y");
    let width = opt_i32(args, "width");
    let height = opt_i32(args, "height");
    if x.is_none() && y.is_none() && width.is_none() && height.is_none() {
        return Err("provide at least one of x, y, width, or height".to_string());
    }
    let payload = bridge
        .request(IpcRequest::MoveResizeWindow {
            window_id,
            x,
            y,
            width,
            height,
        })
        .map_err(map_input_ipc_error)?;
    let window = match payload {
        IpcPayload::Windows { windows } => windows.into_iter().find(|w| w.id == window_id),
        _ => None,
    };
    Ok(json!({
        "ok": true,
        "window_id": window_id,
        "window": window,
    }))
}

fn handle_toggle_shell_ui(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let surface = req_str(args, "surface")?;
    match surface {
        "app_drawer" => {
            bridge.request(IpcRequest::ToggleOverview)?;
        }
        "screenshot_ui" => {
            bridge.request(IpcRequest::OpenScreenshotUi)?;
        }
        "clipboard" => {
            bridge.request(IpcRequest::ToggleClipboard)?;
        }
        "dynamic_island" => {
            bridge.request(IpcRequest::ToggleDynamicIsland)?;
        }
        "spotlight" => {
            if bridge.request(IpcRequest::ToggleSpotlight).is_err() {
                // Fallback directly to live neon-shell Spotlight control socket when running against
                // a pre-restart compositor instance.
                let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        std::path::PathBuf::from(format!("/run/user/{}", neon_ipc::current_uid()))
                    });
                let sock = runtime_dir.join("neon-de").join("spotlight.sock");
                let mut stream = std::os::unix::net::UnixStream::connect(&sock)
                    .map_err(|e| format!("failed to toggle spotlight via {}: {e}", sock.display()))?;
                use std::io::Write;
                writeln!(stream, "toggle")
                    .map_err(|e| format!("failed writing spotlight toggle: {e}"))?;
            }
        }
        other => {
            return Err(format!(
                "invalid surface '{other}' (expected app_drawer, screenshot_ui, clipboard, dynamic_island, or spotlight)"
            ));
        }
    }
    Ok(json!({ "ok": true, "surface": surface }))
}

fn handle_open_url_or_file(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let target = req_str(args, "target")?.trim();
    if target.is_empty() {
        return Err("target cannot be empty".to_string());
    }
    let is_allowed_uri = target.starts_with("https://")
        || target.starts_with("http://")
        || target.starts_with("mailto:")
        || target.starts_with("file://");
    let is_abs_path = Path::new(target).is_absolute() && !target.contains("..");
    if !is_allowed_uri && !is_abs_path {
        return Err(
            "target must be an http(s)/mailto/file URI or an absolute local path without '..'"
                .to_string(),
        );
    }

    let mut cmd = Command::new("xdg-open");
    cmd.arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    apply_session_env(&mut cmd, bridge);
    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn xdg-open for '{target}': {e}"))?;
    Ok(json!({ "ok": true, "target": target, "pid": child.id() }))
}

fn handle_control_system(args: &Value) -> Result<Value, String> {
    let mut applied: Vec<String> = Vec::new();

    if let Some(pct) = opt_u32(args, "brightness_percent") {
        let clamped = pct.clamp(5, 100);
        execute_system_action(&SystemAction::SetBrightness(clamped))?;
        applied.push(format!("brightness={clamped}%"));
    }
    if let Some(pct) = opt_u32(args, "volume_percent") {
        let clamped = pct.clamp(0, 150);
        execute_system_action(&SystemAction::SetSinkVolume(clamped as f32 / 100.0))?;
        applied.push(format!("volume={clamped}%"));
    }
    if let Some(mute_cmd) = opt_str(args, "mute") {
        match mute_cmd.as_str() {
            "mute" => execute_system_action(&SystemAction::SetSinkMute(true))?,
            "unmute" => execute_system_action(&SystemAction::SetSinkMute(false))?,
            "toggle" => execute_system_action(&SystemAction::ToggleSinkMute)?,
            other => return Err(format!("invalid mute action: {other}")),
        }
        applied.push(format!("mute={mute_cmd}"));
    }
    if let Some(wifi) = opt_bool(args, "wifi_enabled") {
        execute_system_action(&SystemAction::SetWifiEnabled(wifi))?;
        applied.push(format!("wifi={wifi}"));
    }
    if let Some(bt) = opt_bool(args, "bluetooth_powered") {
        execute_system_action(&SystemAction::SetBluetoothPowered(bt))?;
        applied.push(format!("bluetooth={bt}"));
    }
    if let Some(prof) = opt_str(args, "power_profile") {
        if !matches!(prof.as_str(), "power-saver" | "balanced" | "performance") {
            return Err(format!("invalid power_profile: {prof}"));
        }
        execute_system_action(&SystemAction::SetPowerProfile(prof.clone()))?;
        applied.push(format!("power_profile={prof}"));
    }
    if let Some(media) = opt_str(args, "media_action") {
        let method = match media.as_str() {
            "play_pause" => "PlayPause",
            "next" => "Next",
            "previous" => "Previous",
            other => return Err(format!("invalid media_action: {other}")),
        };
        execute_system_action(&SystemAction::MediaCommand {
            bus_name: None,
            method: method.to_string(),
        })?;
        applied.push(format!("media={media}"));
    }

    if applied.is_empty() {
        return Err(
            "provide at least one field: brightness_percent, volume_percent, mute, wifi_enabled, bluetooth_powered, power_profile, or media_action".to_string(),
        );
    }

    Ok(json!({ "ok": true, "applied": applied }))
}

fn handle_send_notification(args: &Value) -> Result<Value, String> {
    let title = req_str(args, "title")?;
    let body = req_str(args, "body")?;
    let app_name = opt_str(args, "app_name").unwrap_or_else(|| "NEON MCP".to_string());
    let urgency = match opt_str(args, "urgency").as_deref() {
        Some("low") => NotificationUrgency::Low,
        Some("critical") => NotificationUrgency::Critical,
        _ => NotificationUrgency::Normal,
    };
    let timeout_ms = opt_i32(args, "timeout_ms").unwrap_or(4500).clamp(1000, 30000);

    for bus in ["org.freedesktop.Notifications", "org.neonde.Notifications"] {
        if let Ok(id) = send_dbus_notification(bus, &app_name, title, body, urgency, timeout_ms) {
            return Ok(json!({ "ok": true, "notification_id": id, "bus": bus }));
        }
    }
    Err("no active desktop notification daemon responded on session D-Bus".to_string())
}

fn handle_list_apps(args: &Value) -> Result<Value, String> {
    let query = opt_str(args, "query").unwrap_or_default().to_lowercase();
    let limit = opt_u32(args, "limit").unwrap_or(40).clamp(1, 200) as usize;
    let apps = discover_installed_apps();
    let matched: Vec<Value> = apps
        .into_iter()
        .filter(|a| {
            if query.is_empty() {
                return true;
            }
            a.name.to_lowercase().contains(&query)
                || a.desktop_id.to_lowercase().contains(&query)
                || a.comment
                    .as_deref()
                    .map(|c| c.to_lowercase().contains(&query))
                    .unwrap_or(false)
        })
        .take(limit)
        .map(|a| {
            json!({
                "desktop_id": a.desktop_id,
                "name": a.name,
                "comment": a.comment,
                "categories": a.categories,
            })
        })
        .collect();
    Ok(json!({ "count": matched.len(), "apps": matched }))
}

fn handle_launch_app(args: &Value, bridge: &NeonBridge) -> Result<Value, String> {
    let target = req_str(args, "app")?.trim();
    if target.is_empty() {
        return Err("app parameter cannot be empty".to_string());
    }
    let extra_args: Vec<String> = match args.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| "launch_app args entries must be strings".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err("launch_app args must be an array of strings".to_string()),
    };
    let wait_ms = opt_u32(args, "wait_for_window_ms").unwrap_or(0).clamp(0, 10_000) as u64;

    let apps = discover_installed_apps();
    let lower = target.to_lowercase();
    let found: InstalledApp = apps
        .iter()
        .find(|a| a.desktop_id.eq_ignore_ascii_case(target))
        .or_else(|| apps.iter().find(|a| a.name.eq_ignore_ascii_case(target)))
        .or_else(|| {
            apps.iter().find(|a| {
                a.desktop_id
                    .strip_suffix(".desktop")
                    .map(|s| s.eq_ignore_ascii_case(target))
                    .unwrap_or(false)
            })
        })
        .or_else(|| {
            apps.iter()
                .find(|a| a.name.to_lowercase().contains(&lower))
        })
        .cloned()
        .ok_or_else(|| {
            format!("no installed XDG desktop application matched '{target}' (use list_apps first)")
        })?;

    let (raw_program, mut raw_args) = parse_desktop_exec(&found.exec)
        .ok_or_else(|| format!("application '{}' has an invalid Exec line", found.name))?;
    raw_args.extend(extra_args);

    let (program, cmd_args) = if found.terminal {
        neon_system::apps::wrap_terminal_command(&raw_program, &raw_args).ok_or_else(|| {
            format!(
                "application '{}' requires a terminal emulator, but none was found in PATH",
                found.name
            )
        })?
    } else {
        (raw_program, raw_args)
    };

    let existing_window_ids: HashSet<u64> = if wait_ms > 0 {
        match bridge.request(IpcRequest::GetWindows) {
            Ok(IpcPayload::Windows { windows }) => windows.into_iter().map(|w| w.id).collect(),
            _ => HashSet::new(),
        }
    } else {
        HashSet::new()
    };

    let mut cmd = Command::new(&program);
    cmd.args(&cmd_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(ref dir) = found.working_dir {
        let p = Path::new(dir);
        if p.is_dir() {
            cmd.current_dir(p);
        }
    }
    apply_session_env(&mut cmd, bridge);

    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch '{}' ({program}): {e}", found.name))?;

    let mut opened_window: Option<WindowInfo> = None;
    if wait_ms > 0 {
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(100));
            if let Ok(IpcPayload::Windows { windows }) = bridge.request(IpcRequest::GetWindows)
                && let Some(new_win) = windows
                    .into_iter()
                    .find(|w| !existing_window_ids.contains(&w.id))
            {
                let sized = new_win.width > 0 && new_win.height > 0;
                opened_window = Some(new_win);
                if sized {
                    break;
                }
            }
        }
    }

    Ok(json!({
        "ok": true,
        "desktop_id": found.desktop_id,
        "name": found.name,
        "pid": child.id(),
        "window": opened_window,
    }))
}

/// Safely splits an XDG Desktop Entry `Exec=` value into `(program, args)`, stripping standard
/// XDG field codes (`%u`, `%U`, `%f`, `%F`, `%i`, `%c`, `%k`, etc.) without invoking a shell.
pub fn parse_desktop_exec(exec: &str) -> Option<(String, Vec<String>)> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in exec.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escaped = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }

    let filtered: Vec<String> = tokens
        .into_iter()
        .filter(|tok| {
            !(tok.starts_with('%') && tok.len() == 2 && tok.as_bytes()[1].is_ascii_alphabetic())
        })
        .collect();

    let mut iter = filtered.into_iter();
    let prog = iter.next()?;
    if prog.is_empty() {
        return None;
    }
    Some((prog, iter.collect()))
}

fn tool_def(
    name: &str,
    description: &str,
    input_schema: Value,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": idempotent,
            "openWorldHint": false
        }
    })
}

fn to_json<T: serde::Serialize>(val: T) -> Result<Value, String> {
    serde_json::to_value(val).map_err(|e| format!("failed to serialize response: {e}"))
}

fn req_u64(args: &Value, key: &str) -> Result<u64, String> {
    args.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing or invalid integer parameter: {key}"))
}

fn req_f64(args: &Value, key: &str) -> Result<f64, String> {
    args.get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("missing or invalid number parameter: {key}"))
}

fn req_usize(args: &Value, key: &str) -> Result<usize, String> {
    req_u64(args, key).map(|v| v as usize)
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing or invalid string parameter: {key}"))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(String::from)
}

fn opt_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn opt_u32(args: &Value, key: &str) -> Option<u32> {
    args.get(key).and_then(Value::as_u64).map(|v| v as u32)
}

fn opt_i32(args: &Value, key: &str) -> Option<i32> {
    args.get(key).and_then(Value::as_i64).map(|v| v as i32)
}

fn opt_f32(args: &Value, key: &str) -> Option<f32> {
    args.get(key).and_then(Value::as_f64).map(|v| v as f32)
}

fn opt_f64(args: &Value, key: &str) -> Option<f64> {
    args.get(key).and_then(Value::as_f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufReader, Cursor, Write},
        thread,
    };

    use neon_ipc::{
        IpcRequestEnvelope, IpcResult, IpcServerMessage, PROTOCOL_VERSION, WorkspaceInfo,
        bind_ipc_listener, encode_frame, read_frame,
    };

    use crate::protocol::run_stdio_loop;

    #[test]
    fn parse_desktop_exec_strips_xdg_field_codes_and_preserves_quoted_args() {
        let (prog, args) = parse_desktop_exec(r#"/usr/bin/firefox --new-window "My Profile" %U"#)
            .expect("valid exec");
        assert_eq!(prog, "/usr/bin/firefox");
        assert_eq!(args, vec!["--new-window", "My Profile"]);
        assert!(parse_desktop_exec("   ").is_none());
    }

    #[test]
    fn tool_and_resource_catalogs_are_valid_and_unique() {
        let tools = list_tool_definitions();
        assert!(tools.len() >= 40);
        let mut names = std::collections::HashSet::new();
        for t in &tools {
            let name = t["name"].as_str().expect("tool name");
            assert!(names.insert(name), "duplicate MCP tool name: {name}");
            assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
            assert_eq!(t["inputSchema"]["type"], "object");
        }
        for required in [
            "mouse_move",
            "mouse_click",
            "mouse_button",
            "mouse_drag",
            "mouse_scroll",
            "type_text",
            "press_key",
            "get_cursor_position",
            "read_screen_text",
            "get_clipboard",
            "set_clipboard",
            "move_resize_window",
            "open_url_or_file",
            "wait",
            "toggle_shell_ui",
        ] {
            assert!(names.contains(required), "missing full-control MCP tool: {required}");
        }
        assert_eq!(list_resource_definitions().len(), 3);
    }

    #[test]
    fn mcp_stdio_roundtrip_initialize_tools_and_input_injection_mock_ipc() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("ipc-wayland-test.sock");
        let listener = bind_ipc_listener(&sock_path).unwrap();
        listener.set_nonblocking(false).unwrap();

        // Spawn a lightweight mock NEON DE IPC compositor handling workspaces, overview,
        // mouse move, mouse click (down + up), and press_key (ctrl down, l down, l up, ctrl up).
        let server = thread::spawn(move || {
            for _ in 0..9 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let env: IpcRequestEnvelope = read_frame(&mut reader).unwrap();
                let payload = match env.request {
                    IpcRequest::GetWorkspaces => IpcPayload::Workspaces {
                        workspaces: vec![
                            WorkspaceInfo {
                                id: 1,
                                index: 0,
                                active: true,
                                pinned: true,
                                window_ids: vec![42],
                            },
                            WorkspaceInfo {
                                id: 2,
                                index: 1,
                                active: false,
                                pinned: false,
                                window_ids: vec![],
                            },
                        ],
                    },
                    IpcRequest::SetOverview { open } => IpcPayload::Overview { open },
                    IpcRequest::InjectPointerMove { x, y } => IpcPayload::Pointer {
                        x,
                        y,
                        focused_window_id: Some(42),
                        window_under_id: Some(42),
                    },
                    IpcRequest::InjectPointerButton { x, y, .. } => IpcPayload::Pointer {
                        x: x.unwrap_or(320.0),
                        y: y.unwrap_or(240.0),
                        focused_window_id: Some(42),
                        window_under_id: Some(42),
                    },
                    IpcRequest::InjectKey { .. } => IpcPayload::Ack,
                    other => panic!("unexpected mock IPC request: {other:?}"),
                };
                let resp = IpcServerMessage::Response {
                    version: PROTOCOL_VERSION,
                    id: env.id,
                    result: IpcResult::Ok { payload },
                };
                stream.write_all(&encode_frame(&resp).unwrap()).unwrap();
                stream.flush().unwrap();
            }
        });

        let input = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}).to_string(),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string(),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_workspaces","arguments":{}}}).to_string(),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"set_app_drawer","arguments":{"open":true}}}).to_string(),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"mouse_move","arguments":{"x":320,"y":240}}}).to_string(),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"mouse_click","arguments":{"x":320,"y":240,"button":"left"}}}).to_string(),
            json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"press_key","arguments":{"combo":"ctrl+l"}}}).to_string(),
            json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"take_screenshot","arguments":{"path":"relative/evil.png"}}}).to_string(),
        ]
        .join("\n")
            + "\n";

        let mut out = Vec::new();
        let bridge = NeonBridge::new(Some(sock_path));
        run_stdio_loop(Cursor::new(input.as_bytes()), &mut out, &bridge).unwrap();
        server.join().unwrap();

        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 8);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "neon-mcp");
        assert!(lines[1]["result"]["tools"].as_array().unwrap().len() >= 40);
        assert_eq!(lines[2]["result"]["isError"], false);
        assert_eq!(lines[2]["result"]["structuredContent"]["count"], 2);
        assert_eq!(lines[3]["result"]["isError"], false);
        assert_eq!(lines[3]["result"]["structuredContent"]["app_drawer_open"], true);
        assert_eq!(lines[4]["result"]["isError"], false);
        assert_eq!(lines[4]["result"]["structuredContent"]["x"], 320.0);
        assert_eq!(lines[5]["result"]["isError"], false);
        assert_eq!(lines[5]["result"]["structuredContent"]["button"], "left");
        assert_eq!(lines[6]["result"]["isError"], false);
        assert_eq!(lines[6]["result"]["structuredContent"]["keycodes"], json!([37, 46]));
        assert_eq!(lines[7]["result"]["isError"], true);
    }
}
