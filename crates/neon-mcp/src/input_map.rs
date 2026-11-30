//! Keycode, mouse-button, base64, PNG metadata, and Tesseract OCR TSV helpers for `neon-mcp`.
//!
//! Converts ergonomic human key names (`"ctrl"`, `"Return"`, `"F5"`, `"Left"`) and US-ASCII
//! characters into Linux evdev + 8 XKB keycodes consumed directly by `neon-compositor`'s
//! Smithay seat.

use serde::Serialize;

/// Standard Linux evdev mouse button codes (`linux/input-event-codes.h`).
pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;

/// XKB keycode (`evdev + 8`) for Left Shift (`KEY_LEFTSHIFT = 42`).
pub const XKB_LEFTSHIFT: u32 = 42 + 8;
/// XKB keycode (`evdev + 8`) for Left Control (`KEY_LEFTCTRL = 29`).
pub const XKB_LEFTCTRL: u32 = 29 + 8;
/// XKB keycode (`evdev + 8`) for `v` (`KEY_V = 47`).
pub const XKB_KEY_V: u32 = 47 + 8;
/// XKB keycode (`evdev + 8`) for Return/Enter (`KEY_ENTER = 28`).
pub const XKB_RETURN: u32 = 28 + 8;

/// Parses a mouse button name (`left`, `right`, `middle`, `back`, `forward`) to a Linux evdev code.
pub fn parse_mouse_button(name: &str) -> Result<u32, String> {
    match name.trim().to_ascii_lowercase().as_str() {
        "left" | "primary" | "1" => Ok(BTN_LEFT),
        "right" | "secondary" | "2" => Ok(BTN_RIGHT),
        "middle" | "wheel" | "3" => Ok(BTN_MIDDLE),
        "back" | "side" | "4" => Ok(BTN_SIDE),
        "forward" | "extra" | "5" => Ok(BTN_EXTRA),
        other => Err(format!(
            "unsupported mouse button '{other}' (expected left, right, middle, back, or forward)"
        )),
    }
}

/// Maps a named key or single US-ASCII key token to its XKB keycode (`evdev + 8`).
///
/// For shifted single characters like `'!'` or `'A'`, use [`char_to_xkb`] so Shift is handled.
pub fn key_name_to_xkb(name: &str) -> Result<u32, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("key name cannot be empty".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let evdev: u32 = match lower.as_str() {
        // Modifiers
        "ctrl" | "control" | "lctrl" | "ctrl_l" | "control_l" | "leftctrl" => 29,
        "rctrl" | "ctrl_r" | "control_r" | "rightctrl" => 97,
        "shift" | "lshift" | "shift_l" | "leftshift" => 42,
        "rshift" | "shift_r" | "rightshift" => 54,
        "alt" | "lalt" | "alt_l" | "leftalt" | "option" => 56,
        "ralt" | "alt_r" | "rightalt" | "altgr" => 100,
        "super" | "meta" | "win" | "logo" | "cmd" | "command" | "super_l" | "lsuper" => 125,
        "rsuper" | "super_r" | "rightsuper" => 126,

        // Editing / Navigation
        "esc" | "escape" => 1,
        "backspace" | "bs" | "back_space" => 14,
        "tab" => 15,
        "enter" | "return" | "ret" | "cr" => 28,
        "space" | "spacebar" => 57,
        "capslock" | "caps_lock" | "caps" => 58,
        "numlock" | "num_lock" => 69,
        "scrolllock" | "scroll_lock" => 70,
        "print" | "printscreen" | "print_screen" | "prtsc" | "sysrq" => 99,
        "home" => 102,
        "up" | "arrowup" | "arrow_up" => 103,
        "pageup" | "page_up" | "pgup" | "prior" => 104,
        "left" | "arrowleft" | "arrow_left" => 105,
        "right" | "arrowright" | "arrow_right" => 106,
        "end" => 107,
        "down" | "arrowdown" | "arrow_down" => 108,
        "pagedown" | "page_down" | "pgdn" | "next" => 109,
        "insert" | "ins" => 110,
        "delete" | "del" => 111,
        "menu" | "compose" | "contextmenu" => 127,
        "pause" | "break" => 119,

        // Function keys
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "f11" => 87,
        "f12" => 88,

        // Media keys
        "mute" | "audiomute" | "xf86audiomute" => 113,
        "volumedown" | "volume_down" | "xf86audiolowervolume" => 114,
        "volumeup" | "volume_up" | "xf86audioraisevolume" => 115,
        "playpause" | "play_pause" | "xf86audioplay" => 164,
        "nextsong" | "medianext" | "xf86audionext" => 163,
        "previoussong" | "mediaprev" | "xf86audioprev" => 165,

        // Named punctuation
        "minus" | "hyphen" | "-" => 12,
        "equal" | "equals" | "=" => 13,
        "leftbracket" | "bracketleft" | "[" => 26,
        "rightbracket" | "bracketright" | "]" => 27,
        "semicolon" | ";" => 39,
        "apostrophe" | "quote" | "'" => 40,
        "grave" | "backtick" | "`" => 41,
        "backslash" | "\\" => 43,
        "comma" | "," => 51,
        "period" | "dot" | "." => 52,
        "slash" | "/" => 53,
        "plus" => 13,

        // Single alphanumeric character
        s if s.len() == 1 => {
            let ch = s.chars().next().unwrap();
            if let Some((xkb, _)) = char_to_xkb(ch) {
                return Ok(xkb);
            }
            return Err(format!("unknown key name: '{name}'"));
        }
        _ => return Err(format!("unknown key name: '{name}'")),
    };
    Ok(evdev + 8)
}

/// Maps a printable US-ASCII character (plus `\n` and `\t`) to `(xkb_keycode, needs_shift)`.
///
/// Returns `None` for non-ASCII characters (callers fall back seamlessly to Wayland clipboard paste).
pub fn char_to_xkb(ch: char) -> Option<(u32, bool)> {
    let (evdev, shift): (u32, bool) = match ch {
        'a' => (30, false),
        'b' => (48, false),
        'c' => (46, false),
        'd' => (32, false),
        'e' => (18, false),
        'f' => (33, false),
        'g' => (34, false),
        'h' => (35, false),
        'i' => (23, false),
        'j' => (36, false),
        'k' => (37, false),
        'l' => (38, false),
        'm' => (50, false),
        'n' => (49, false),
        'o' => (24, false),
        'p' => (25, false),
        'q' => (16, false),
        'r' => (19, false),
        's' => (31, false),
        't' => (20, false),
        'u' => (22, false),
        'v' => (47, false),
        'w' => (17, false),
        'x' => (45, false),
        'y' => (21, false),
        'z' => (44, false),

        'A' => (30, true),
        'B' => (48, true),
        'C' => (46, true),
        'D' => (32, true),
        'E' => (18, true),
        'F' => (33, true),
        'G' => (34, true),
        'H' => (35, true),
        'I' => (23, true),
        'J' => (36, true),
        'K' => (37, true),
        'L' => (38, true),
        'M' => (50, true),
        'N' => (49, true),
        'O' => (24, true),
        'P' => (25, true),
        'Q' => (16, true),
        'R' => (19, true),
        'S' => (31, true),
        'T' => (20, true),
        'U' => (22, true),
        'V' => (47, true),
        'W' => (17, true),
        'X' => (45, true),
        'Y' => (21, true),
        'Z' => (44, true),

        '1' => (2, false),
        '2' => (3, false),
        '3' => (4, false),
        '4' => (5, false),
        '5' => (6, false),
        '6' => (7, false),
        '7' => (8, false),
        '8' => (9, false),
        '9' => (10, false),
        '0' => (11, false),

        '!' => (2, true),
        '@' => (3, true),
        '#' => (4, true),
        '$' => (5, true),
        '%' => (6, true),
        '^' => (7, true),
        '&' => (8, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),

        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        '\\' => (43, false),
        '|' => (43, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '`' => (41, false),
        '~' => (41, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        ' ' => (57, false),
        '\t' => (15, false),
        '\n' => (28, false),
        _ => return None,
    };
    Some((evdev + 8, shift))
}

/// Parses a shortcut combo string such as `"ctrl+shift+t"` or `"Return"` into individual key names.
pub fn parse_key_combo(combo: &str) -> Result<Vec<String>, String> {
    let trimmed = combo.trim();
    if trimmed.is_empty() {
        return Err("key combo cannot be empty".to_string());
    }
    if trimmed == "+" {
        return Ok(vec!["+".to_string()]);
    }
    let parts: Vec<String> = trimmed
        .split('+')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(format!("invalid key combo: '{combo}'"));
    }
    Ok(parts)
}

/// Standard RFC 4648 base64 encoder (zero external dependencies).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Verifies a PNG buffer has a valid signature, `IHDR` dimensions, and trailing `IEND` chunk.
pub fn inspect_complete_png(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    const PNG_IEND: &[u8; 12] = b"\x00\x00\x00\x00IEND\xaeB`\x82";
    if bytes.len() < 36 || &bytes[0..8] != PNG_SIG || &bytes[bytes.len() - 12..] != PNG_IEND {
        return None;
    }
    if &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

/// Recognized OCR word with exact desktop screen coordinates and click center.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OcrBox {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub center_x: i32,
    pub center_y: i32,
    pub confidence: i32,
}

/// Parsed OCR summary containing full text, merged lines, and clickable word boxes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParsedOcr {
    pub text: String,
    pub lines: Vec<OcrBox>,
    pub words: Vec<OcrBox>,
}

/// Parses `tesseract <img.png> stdout --psm 3 tsv` output into clickable screen-coordinate boxes.
pub fn parse_tesseract_tsv(
    tsv: &str,
    origin_x: i32,
    origin_y: i32,
    min_confidence: i32,
) -> ParsedOcr {
    let mut words: Vec<OcrBox> = Vec::new();
    let mut line_groups: Vec<((i32, i32, i32, i32), Vec<OcrBox>)> = Vec::new();

    for (idx, raw_line) in tsv.lines().enumerate() {
        if idx == 0 {
            continue; // Header row
        }
        let cols: Vec<&str> = raw_line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let level: i32 = cols[0].parse().unwrap_or(0);
        if level != 5 {
            continue; // Word level only
        }
        let text = cols[11].trim();
        if text.is_empty() {
            continue;
        }
        let conf: f32 = cols[10].parse().unwrap_or(-1.0);
        let conf_i = conf.round() as i32;
        if conf_i < min_confidence {
            continue;
        }
        let page: i32 = cols[1].parse().unwrap_or(0);
        let block: i32 = cols[2].parse().unwrap_or(0);
        let par: i32 = cols[3].parse().unwrap_or(0);
        let line_num: i32 = cols[4].parse().unwrap_or(0);
        let left: i32 = cols[6].parse().unwrap_or(0);
        let top: i32 = cols[7].parse().unwrap_or(0);
        let width: i32 = cols[8].parse().unwrap_or(0).max(1);
        let height: i32 = cols[9].parse().unwrap_or(0).max(1);

        let x = origin_x + left;
        let y = origin_y + top;
        let word_box = OcrBox {
            text: text.to_string(),
            x,
            y,
            width,
            height,
            center_x: x + width / 2,
            center_y: y + height / 2,
            confidence: conf_i,
        };
        words.push(word_box.clone());

        let key = (page, block, par, line_num);
        if let Some((_, list)) = line_groups.last_mut().filter(|(k, _)| *k == key) {
            list.push(word_box);
        } else {
            line_groups.push((key, vec![word_box]));
        }
    }

    let mut lines: Vec<OcrBox> = Vec::with_capacity(line_groups.len());
    let mut full_lines: Vec<String> = Vec::with_capacity(line_groups.len());
    for (_, group) in line_groups {
        let x0 = group.iter().map(|w| w.x).min().unwrap_or(origin_x);
        let y0 = group.iter().map(|w| w.y).min().unwrap_or(origin_y);
        let x1 = group
            .iter()
            .map(|w| w.x + w.width)
            .max()
            .unwrap_or(x0 + 1);
        let y1 = group
            .iter()
            .map(|w| w.y + w.height)
            .max()
            .unwrap_or(y0 + 1);
        let avg_conf =
            group.iter().map(|w| w.confidence).sum::<i32>() / (group.len().max(1) as i32);
        let joined = group
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        full_lines.push(joined.clone());
        let w = (x1 - x0).max(1);
        let h = (y1 - y0).max(1);
        lines.push(OcrBox {
            text: joined,
            x: x0,
            y: y0,
            width: w,
            height: h,
            center_x: x0 + w / 2,
            center_y: y0 + h / 2,
            confidence: avg_conf,
        });
    }

    ParsedOcr {
        text: full_lines.join("\n"),
        lines,
        words,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_char_mappings_match_linux_xkb_evdev_plus_8() {
        assert_eq!(key_name_to_xkb("ctrl").unwrap(), 37);
        assert_eq!(key_name_to_xkb("alt").unwrap(), 64);
        assert_eq!(key_name_to_xkb("super").unwrap(), 133);
        assert_eq!(key_name_to_xkb("Return").unwrap(), 36);
        assert_eq!(key_name_to_xkb("F3").unwrap(), 69);
        assert_eq!(char_to_xkb('a'), Some((38, false)));
        assert_eq!(char_to_xkb('A'), Some((38, true)));
        assert_eq!(char_to_xkb('@'), Some((11, true)));
        assert_eq!(char_to_xkb('€'), None);
        assert_eq!(parse_mouse_button("left").unwrap(), BTN_LEFT);
        assert_eq!(parse_mouse_button("right").unwrap(), BTN_RIGHT);
        assert_eq!(
            parse_key_combo("ctrl+shift+t").unwrap(),
            vec!["ctrl", "shift", "t"]
        );
    }

    #[test]
    fn base64_and_ocr_tsv_parser_work_cleanly() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"NEON DE"), "TkVPTiBERQ==");

        let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
5\t1\t1\t1\t1\t1\t10\t20\t40\t16\t95\tSign
5\t1\t1\t1\t1\t2\t56\t20\t20\t16\t93\tIn
5\t1\t1\t1\t1\t3\t80\t20\t10\t16\t5\tnoise
";
        let parsed = parse_tesseract_tsv(tsv, 100, 200, 30);
        assert_eq!(parsed.text, "Sign In");
        assert_eq!(parsed.words.len(), 2);
        assert_eq!(parsed.words[0].center_x, 130);
        assert_eq!(parsed.words[0].center_y, 228);
        assert_eq!(parsed.lines.len(), 1);
        assert_eq!(parsed.lines[0].x, 110);
        assert_eq!(parsed.lines[0].width, 66);
    }
}
