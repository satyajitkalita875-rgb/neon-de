//! Multi-source universal desktop search engine for **NEON Spotlight**.
//!
//! Searches across:
//! 1. Built-in Math, Percentage, Hex/Bin, & Unit Converter
//! 2. Installed XDG Applications (`DesktopApp`)
//! 3. Live Open Windows across all Workspaces (`WindowInfo`)
//! 4. Background-indexed `$HOME` Files & Folders + `recently-used.xbel` + direct path browsing
//! 5. NEON DE System Settings pages (opens directly to `--page <category>`)
//! 6. Desktop Quick Commands (Dark/Light toggle, Lock, Screenshot, Record, Quick Settings, etc.)
//! 7. Live Clipboard History (`ClipboardStore`)
//! 8. Direct URLs & Web Search fallback

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use neon_ipc::{WindowInfo, WorkspaceInfo};
use neon_system::clipboard::{ClipboardEntry, format_relative_age, now_unix_secs};

use crate::desktop_apps::DesktopApp;

/// Maximum number of filesystem entries held in the background `$HOME` index.
const MAX_INDEXED_FILES: usize = 30_000;
/// Maximum directory traversal depth under `$HOME`.
const MAX_INDEX_DEPTH: u8 = 5;

/// Active Spotlight category filter chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpotlightFilter {
    All,
    Apps,
    Files,
    Windows,
    Settings,
    Commands,
    Clipboard,
}

impl SpotlightFilter {
    pub const ALL: [SpotlightFilter; 7] = [
        Self::All,
        Self::Apps,
        Self::Files,
        Self::Windows,
        Self::Settings,
        Self::Commands,
        Self::Clipboard,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Apps => "Apps",
            Self::Files => "Files",
            Self::Windows => "Windows",
            Self::Settings => "Settings",
            Self::Commands => "Commands",
            Self::Clipboard => "Clipboard",
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let idx = Self::ALL.iter().position(|&f| f == self).unwrap_or(0);
        Self::ALL[(idx + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Actionable desktop command exposed inside Spotlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpotlightCommand {
    ToggleDarkLight,
    SetDarkMode,
    SetLightMode,
    OpenQuickSettings,
    OpenNotifications,
    OpenWorkspaces,
    OpenLaunchpad,
    OpenPowerMenu,
    TakeScreenshotInteractive,
    TakeScreenshotFull,
    StartScreenRecording,
    LockScreen,
    SuspendSystem,
    RestartSystem,
    ShutdownSystem,
    OpenFilesHome,
    OpenTrash,
    OpenTerminal,
    OpenSettings,
    ToggleWifi,
    ToggleBluetooth,
    ToggleMute,
    RefreshFileIndex,
}

/// Typed payload for a single Spotlight result row.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum ResultKind {
    Calculator {
        expression: String,
        value: String,
        detail: String,
    },
    App {
        app: DesktopApp,
    },
    Window {
        window_id: u64,
        workspace_index: usize,
        app_id: String,
        title: String,
        minimized: bool,
        maximized: bool,
        focused: bool,
        width: i32,
        height: i32,
    },
    File {
        path: PathBuf,
        is_dir: bool,
        is_recent: bool,
    },
    Setting {
        category_id: &'static str,
        category_title: &'static str,
        description: &'static str,
        icon_name: &'static str,
        badge_class: &'static str,
    },
    Command {
        action: SpotlightCommand,
        description: &'static str,
        icon_name: &'static str,
    },
    Clipboard {
        text: String,
        preview: String,
        age: String,
        line_count: usize,
        char_count: usize,
        pinned: bool,
    },
    Web {
        query: String,
        url: String,
        is_direct_url: bool,
    },
}

/// Ranked Spotlight hit displayed in the left list and previewed in the right Quick Look pane.
#[derive(Debug, Clone)]
pub struct SpotlightResult {
    pub title: String,
    pub subtitle: String,
    pub section: &'static str,
    pub score: u32,
    pub kind: ResultKind,
}

#[derive(Debug, Clone)]
struct IndexedFile {
    path: PathBuf,
    name: String,
    name_lower: String,
    rel_lower: String,
    is_dir: bool,
    is_recent: bool,
    depth: u8,
}

/// Background-populated `$HOME` filesystem + `recently-used.xbel` index.
#[derive(Clone)]
pub struct FileIndex {
    entries: Arc<RwLock<Vec<IndexedFile>>>,
    indexing: Arc<AtomicBool>,
    last_indexed: Arc<RwLock<Option<Instant>>>,
}

impl FileIndex {
    pub fn new_and_start() -> Self {
        let index = Self {
            entries: Arc::new(RwLock::new(Vec::new())),
            indexing: Arc::new(AtomicBool::new(false)),
            last_indexed: Arc::new(RwLock::new(None)),
        };
        index.trigger_refresh(true);
        index
    }

    /// Triggers an asynchronous background refresh if none is running (and stale if `!force`).
    pub fn trigger_refresh(&self, force: bool) {
        if !force
            && let Ok(guard) = self.last_indexed.read()
            && let Some(prev) = *guard
            && prev.elapsed() < Duration::from_secs(45)
        {
            return;
        }
        if self
            .indexing
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let entries_arc = Arc::clone(&self.entries);
        let flag = Arc::clone(&self.indexing);
        let last_arc = Arc::clone(&self.last_indexed);
        thread::spawn(move || {
            let built = build_home_file_index();
            if let Ok(mut w) = entries_arc.write() {
                *w = built;
            }
            if let Ok(mut t) = last_arc.write() {
                *t = Some(Instant::now());
            }
            flag.store(false, Ordering::SeqCst);
        });
    }

    pub fn entry_count(&self) -> usize {
        self.entries.read().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_indexing(&self) -> bool {
        self.indexing.load(Ordering::Relaxed)
    }

    fn search(&self, query_lower: &str, tokens: &[&str], limit: usize) -> Vec<SpotlightResult> {
        // Direct filesystem path completion when typing `/` or `~/`.
        if query_lower.starts_with('/') || query_lower.starts_with("~/") {
            return search_direct_path(query_lower, limit);
        }

        let Ok(guard) = self.entries.read() else {
            return Vec::new();
        };

        let mut scored: Vec<(u32, &IndexedFile)> = Vec::new();

        if query_lower.is_empty() {
            for item in guard.iter().filter(|f| f.is_recent).take(limit) {
                scored.push((650, item));
            }
        } else {
            for item in guard.iter() {
                let Some(mut score) =
                    score_multi_token(&item.name_lower, &item.rel_lower, query_lower, tokens)
                else {
                    continue;
                };
                if item.is_recent {
                    score = score.saturating_add(160);
                }
                if item.is_dir {
                    score = score.saturating_add(25);
                }
                // Prefer shallower, user-facing files over deep nested files.
                score = score.saturating_sub((item.depth as u32) * 18);
                scored.push((score, item));
            }
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.name.len().cmp(&b.1.name.len()))
            });
            scored.truncate(limit);
        }

        let home = home_dir();
        scored
            .into_iter()
            .map(|(score, f)| SpotlightResult {
                title: f.name.clone(),
                subtitle: shorten_home_path(f.path.parent().unwrap_or(&f.path), &home),
                section: if f.is_recent && query_lower.is_empty() {
                    "RECENT FILES"
                } else {
                    "FILES & FOLDERS"
                },
                score,
                kind: ResultKind::File {
                    path: f.path.clone(),
                    is_dir: f.is_dir,
                    is_recent: f.is_recent,
                },
            })
            .collect()
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home"))
}

pub fn shorten_home_path(path: &Path, home: &Path) -> String {
    if let Ok(rel) = path.strip_prefix(home) {
        let s = rel.to_string_lossy();
        if s.is_empty() {
            "~".to_string()
        } else {
            format!("~/{s}")
        }
    } else {
        path.to_string_lossy().into_owned()
    }
}

fn should_skip_dir_name(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | "node_modules"
            | "target"
            | "_build"
            | "__pycache__"
            | ".venv"
            | "venv"
            | ".cache"
            | ".cargo"
            | ".rustup"
            | ".npm"
            | ".nvm"
            | ".gradle"
            | ".m2"
            | ".mozilla"
            | ".thunderbird"
            | ".var"
            | ".wine"
            | ".steam"
            | ".local"
            | "snap"
            | "Trash"
            | "Cache"
            | "CachedData"
            | "GPUCache"
            | "Code Cache"
            | "dist"
    )
}

fn build_home_file_index() -> Vec<IndexedFile> {
    let home = home_dir();
    let mut results = Vec::with_capacity(4096);
    let mut seen: HashSet<PathBuf> = HashSet::with_capacity(4096);

    // 1. Seed with recently-used.xbel (highest relevance)
    for recent_path in parse_recently_used_xbel() {
        if seen.contains(&recent_path) || !recent_path.exists() {
            continue;
        }
        let is_dir = recent_path.is_dir();
        let name = recent_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| recent_path.to_string_lossy().into_owned());
        let rel = shorten_home_path(&recent_path, &home);
        seen.insert(recent_path.clone());
        results.push(IndexedFile {
            path: recent_path,
            name_lower: name.to_lowercase(),
            rel_lower: rel.to_lowercase(),
            name,
            is_dir,
            is_recent: true,
            depth: 0,
        });
    }

    // 2. Priority user directories first (BFS queue so shallow folders are always indexed first)
    let mut queue: std::collections::VecDeque<(PathBuf, u8)> = std::collections::VecDeque::new();
    let priority_dirs = [
        "Desktop",
        "Documents",
        "Downloads",
        "Pictures",
        "Videos",
        "Music",
        "Projects",
        "Workspace",
    ];
    for sub in priority_dirs {
        let p = home.join(sub);
        if p.is_dir() {
            let name = sub.to_string();
            let rel = format!("~/{sub}");
            if seen.insert(p.clone()) {
                results.push(IndexedFile {
                    path: p.clone(),
                    name_lower: name.to_lowercase(),
                    rel_lower: rel.to_lowercase(),
                    name,
                    is_dir: true,
                    is_recent: false,
                    depth: 0,
                });
            }
            queue.push_back((p, 1));
        }
    }

    // Also include top-level home entries and ~/.gemini/antigravity/scratch (user projects!)
    let scratch_dir = home.join(".gemini/antigravity/scratch");
    if scratch_dir.is_dir() {
        queue.push_back((scratch_dir, 1));
    }
    if let Ok(rd) = fs::read_dir(&home) {
        for ent in rd.flatten() {
            let path = ent.path();
            let name = ent.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || should_skip_dir_name(&name) {
                continue;
            }
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let is_dir = ft.is_dir();
            if seen.insert(path.clone()) {
                let rel = shorten_home_path(&path, &home);
                results.push(IndexedFile {
                    path: path.clone(),
                    name_lower: name.to_lowercase(),
                    rel_lower: rel.to_lowercase(),
                    name,
                    is_dir,
                    is_recent: false,
                    depth: 0,
                });
                if is_dir {
                    queue.push_back((path, 1));
                }
            }
        }
    }

    while let Some((dir, depth)) = queue.pop_front() {
        if results.len() >= MAX_INDEXED_FILES || depth > MAX_INDEX_DEPTH {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            if results.len() >= MAX_INDEXED_FILES {
                break;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || should_skip_dir_name(&name) {
                continue;
            }
            let Ok(ft) = ent.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let path = ent.path();
            let is_dir = ft.is_dir();
            if !seen.insert(path.clone()) {
                continue;
            }
            let rel = shorten_home_path(&path, &home);
            results.push(IndexedFile {
                path: path.clone(),
                name_lower: name.to_lowercase(),
                rel_lower: rel.to_lowercase(),
                name,
                is_dir,
                is_recent: false,
                depth,
            });
            if is_dir && depth < MAX_INDEX_DEPTH {
                queue.push_back((path, depth + 1));
            }
        }
    }

    results
}

fn parse_recently_used_xbel() -> Vec<PathBuf> {
    let xbel_path = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".local/share"))
        .join("recently-used.xbel");
    let Ok(content) = fs::read_to_string(&xbel_path) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    let mut rest = content.as_str();
    while let Some(pos) = rest.find("href=\"file://") {
        let after = &rest[pos + 13..];
        let Some(end) = after.find('"') else {
            break;
        };
        let raw_path = &after[..end];
        let decoded = percent_decode(raw_path);
        if !decoded.is_empty() {
            paths.push(PathBuf::from(decoded));
        }
        rest = &after[end + 1..];
    }
    // Most recent items tend to be near the end of XBEL
    paths.reverse();
    paths.truncate(80);
    paths
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn search_direct_path(query: &str, limit: usize) -> Vec<SpotlightResult> {
    let home = home_dir();
    let expanded = if let Some(stripped) = query.strip_prefix("~/") {
        home.join(stripped)
    } else if query == "~" {
        home.clone()
    } else {
        PathBuf::from(query)
    };

    let mut out = Vec::new();
    let (dir, prefix) = if expanded.is_dir() && (query.ends_with('/') || query == "~") {
        (expanded.clone(), String::new())
    } else {
        let parent = expanded
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("/"));
        let pref = expanded
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        (parent, pref)
    };

    // If exact path exists, show it first!
    if expanded.exists() {
        let is_dir = expanded.is_dir();
        let name = expanded
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| expanded.to_string_lossy().into_owned());
        out.push(SpotlightResult {
            title: name,
            subtitle: shorten_home_path(&expanded, &home),
            section: "FILES & FOLDERS",
            score: 1050,
            kind: ResultKind::File {
                path: expanded.clone(),
                is_dir,
                is_recent: false,
            },
        });
    }

    if let Ok(rd) = fs::read_dir(&dir) {
        let mut children: Vec<(PathBuf, String, bool)> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p == expanded {
                    return None;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if !prefix.is_empty() && !name.to_lowercase().contains(&prefix) {
                    return None;
                }
                let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                Some((p, name, is_dir))
            })
            .collect();
        children.sort_by(|a, b| {
            let a_pref = a.1.to_lowercase().starts_with(&prefix);
            let b_pref = b.1.to_lowercase().starts_with(&prefix);
            b_pref
                .cmp(&a_pref)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });
        for (p, name, is_dir) in children.into_iter().take(limit.saturating_sub(out.len())) {
            out.push(SpotlightResult {
                title: name,
                subtitle: shorten_home_path(p.parent().unwrap_or(&p), &home),
                section: "FILES & FOLDERS",
                score: 900,
                kind: ResultKind::File {
                    path: p,
                    is_dir,
                    is_recent: false,
                },
            });
        }
    }
    out
}

/// Complete registry of NEON DE Settings pages searchable directly from Spotlight.
struct SpotlightSettingDef {
    category_id: &'static str,
    category_title: &'static str,
    title: &'static str,
    description: &'static str,
    keywords: &'static str,
    icon_name: &'static str,
    badge_class: &'static str,
}

const SPOTLIGHT_SETTINGS: &[SpotlightSettingDef] = &[
    SpotlightSettingDef {
        category_id: "network",
        category_title: "Wi-Fi & Network",
        title: "Wi-Fi & Network Settings",
        description: "Manage Wi-Fi networks, Ethernet, VPN, DNS, and saved connections.",
        keywords: "wifi wi-fi wireless network internet ip dns ethernet vpn",
        icon_name: "network-wireless-symbolic",
        badge_class: "sl-badge-blue",
    },
    SpotlightSettingDef {
        category_id: "bluetooth",
        category_title: "Bluetooth",
        title: "Bluetooth Devices",
        description: "Turn Bluetooth on or off, pair headphones, speakers, mice, and keyboards.",
        keywords: "bluetooth pair audio headphones speaker mouse keyboard wireless",
        icon_name: "bluetooth-active-symbolic",
        badge_class: "sl-badge-blue",
    },
    SpotlightSettingDef {
        category_id: "appearance",
        category_title: "Appearance",
        title: "Appearance, Theme & Wallpaper",
        description: "Switch Dark/Light mode, accent color, wallpaper, blur, icons, cursor, and fonts.",
        keywords: "appearance theme dark light accent color wallpaper background blur icons cursor font",
        icon_name: "preferences-desktop-theme-symbolic",
        badge_class: "sl-badge-violet",
    },
    SpotlightSettingDef {
        category_id: "desktop",
        category_title: "Desktop",
        title: "Desktop Icons & Top Bar",
        description: "Configure desktop icons, top bar smart hide, clock, and hot corners.",
        keywords: "desktop icons top bar panel menu bar clock hot corner smart hide",
        icon_name: "user-desktop-symbolic",
        badge_class: "sl-badge-sky",
    },
    SpotlightSettingDef {
        category_id: "dock",
        category_title: "Dock & Taskbar",
        title: "Dock, Taskbar & Dynamic Island",
        description: "Configure panel mode, Dynamic Island, dock position, icon size, magnification, and smart hide.",
        keywords: "dock taskbar combined bottom dynamic island magnification auto hide smart hide",
        icon_name: "view-grid-symbolic",
        badge_class: "sl-badge-indigo",
    },
    SpotlightSettingDef {
        category_id: "effects",
        category_title: "Motion & Effects",
        title: "Animations & Visual Effects",
        description: "Tune animation presets, speed, reduced motion, shadows, and window corners.",
        keywords: "animations effects motion preset speed spring glass blur shadows",
        icon_name: "starred-symbolic",
        badge_class: "sl-badge-pink",
    },
    SpotlightSettingDef {
        category_id: "windows",
        category_title: "Windows & Tiling",
        title: "Windows, Tiling & Snapping",
        description: "Configure auto-tiling, snap layouts, gaps, focus mode, and traffic-light buttons.",
        keywords: "window tiling snapping dwindle layout gaps traffic lights close buttons",
        icon_name: "preferences-system-windows-symbolic",
        badge_class: "sl-badge-teal",
    },
    SpotlightSettingDef {
        category_id: "displays",
        category_title: "Displays",
        title: "Displays, Resolution & Brightness",
        description: "Adjust monitor resolution, refresh rate, HiDPI scaling, Night Light, and brightness.",
        keywords: "display monitor screen resolution refresh rate scale hidpi brightness night light",
        icon_name: "video-display-symbolic",
        badge_class: "sl-badge-sky",
    },
    SpotlightSettingDef {
        category_id: "sound",
        category_title: "Sound",
        title: "Sound, Volume & Microphone",
        description: "Select output speakers/headphones, input microphone, and per-app PipeWire volume.",
        keywords: "sound audio volume speaker headphones microphone mic mute pipewire",
        icon_name: "audio-volume-high-symbolic",
        badge_class: "sl-badge-pink",
    },
    SpotlightSettingDef {
        category_id: "input",
        category_title: "Keyboard & Mouse",
        title: "Keyboard Shortcuts, Mouse & Touchpad",
        description: "Configure keyboard layout, custom shortcuts, pointer speed, tap-to-click, and gestures.",
        keywords: "keyboard shortcuts hotkeys mouse touchpad scroll pointer speed gestures",
        icon_name: "input-keyboard-symbolic",
        badge_class: "sl-badge-gray",
    },
    SpotlightSettingDef {
        category_id: "power",
        category_title: "Power & Battery",
        title: "Power Profile & Battery",
        description: "Switch Performance, Balanced, and Power Saver modes and inspect battery health.",
        keywords: "power battery energy sleep performance balanced saver charging",
        icon_name: "battery-good-symbolic",
        badge_class: "sl-badge-green",
    },
    SpotlightSettingDef {
        category_id: "storage",
        category_title: "Storage & Disks",
        title: "Storage & Disk Usage",
        description: "View mounted drives, free disk space, and storage breakdown.",
        keywords: "storage disk drive space nvme ssd partition",
        icon_name: "drive-harddisk-symbolic",
        badge_class: "sl-badge-orange",
    },
    SpotlightSettingDef {
        category_id: "about",
        category_title: "About",
        title: "About This Computer (NEON DE)",
        description: "Inspect CPU, GPU, memory, Wayland session, kernel, and NEON DE version.",
        keywords: "about system info specs cpu gpu ram memory version neon de",
        icon_name: "help-about-symbolic",
        badge_class: "sl-badge-slate",
    },
];

struct SpotlightCommandDef {
    action: SpotlightCommand,
    title: &'static str,
    description: &'static str,
    keywords: &'static str,
    icon_name: &'static str,
}

const SPOTLIGHT_COMMANDS: &[SpotlightCommandDef] = &[
    SpotlightCommandDef {
        action: SpotlightCommand::ToggleDarkLight,
        title: "Toggle Dark / Light Mode",
        description: "Instantly switch NEON DE between Neon Dark and Neon Light.",
        keywords: "dark light theme mode toggle switch appearance",
        icon_name: "weather-clear-night-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::SetDarkMode,
        title: "Switch to Dark Mode",
        description: "Activate Neon Dark across the desktop and apps.",
        keywords: "dark mode night theme neon dark",
        icon_name: "weather-clear-night-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::SetLightMode,
        title: "Switch to Light Mode",
        description: "Activate Neon Light across the desktop and apps.",
        keywords: "light mode day theme neon light",
        icon_name: "weather-clear-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::TakeScreenshotInteractive,
        title: "Take Screenshot (Interactive)",
        description: "Capture a region, window, or screen with the NEON Screenshot toolbar.",
        keywords: "screenshot capture snip screen grab photo",
        icon_name: "camera-photo-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::TakeScreenshotFull,
        title: "Take Full-Screen Screenshot",
        description: "Immediately save a full-screen PNG screenshot to ~/Pictures/Screenshots.",
        keywords: "screenshot full screen print capture",
        icon_name: "applets-screenshooter-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::StartScreenRecording,
        title: "Record Screen Video",
        description: "Open the NEON Screen Recorder overlay.",
        keywords: "record video screencast screen recording capture",
        icon_name: "media-record-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenQuickSettings,
        title: "Open Quick Settings (Control Center)",
        description: "Toggle Wi-Fi, Bluetooth, Brightness, Volume, and Power Profiles.",
        keywords: "quick settings control center wifi bluetooth volume brightness",
        icon_name: "preferences-system-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenNotifications,
        title: "Open Notification Center & Calendar",
        description: "View recent notifications, Do Not Disturb, and the calendar.",
        keywords: "notifications calendar alerts dnd do not disturb",
        icon_name: "preferences-system-notifications-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenWorkspaces,
        title: "Open Workspaces & Task View",
        description: "Switch between Desktops or drag windows across workspaces.",
        keywords: "workspaces desktops task view mission control virtual",
        icon_name: "view-paged-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenLaunchpad,
        title: "Open Launchpad (App Drawer)",
        description: "Browse all installed applications in the fullscreen blurred grid.",
        keywords: "launchpad app drawer applications grid overview",
        icon_name: "view-app-grid-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenFilesHome,
        title: "Open Home Folder in Files",
        description: "Launch NEON Files at your Home directory.",
        keywords: "files finder home folder browse explorer nautilus",
        icon_name: "user-home-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenTrash,
        title: "Open Trash",
        description: "Inspect or empty deleted files in Trash.",
        keywords: "trash bin recycle deleted files",
        icon_name: "user-trash-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenTerminal,
        title: "Open New Terminal",
        description: "Launch your default terminal emulator.",
        keywords: "terminal shell console bash kitty alacritty cli",
        icon_name: "utilities-terminal-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenSettings,
        title: "Open NEON System Settings",
        description: "Launch the NEON DE Settings application.",
        keywords: "settings preferences system configuration control panel",
        icon_name: "emblem-system-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::ToggleWifi,
        title: "Toggle Wi-Fi",
        description: "Enable or disable the wireless radio.",
        keywords: "wifi wireless toggle internet radio",
        icon_name: "network-wireless-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::ToggleBluetooth,
        title: "Toggle Bluetooth",
        description: "Enable or disable the Bluetooth adapter.",
        keywords: "bluetooth toggle radio devices",
        icon_name: "bluetooth-active-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::ToggleMute,
        title: "Mute / Unmute Audio",
        description: "Toggle mute on the default audio output.",
        keywords: "mute unmute sound audio silence volume",
        icon_name: "audio-volume-muted-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::LockScreen,
        title: "Lock Screen",
        description: "Immediately lock the NEON DE session.",
        keywords: "lock screen security password session",
        icon_name: "system-lock-screen-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::OpenPowerMenu,
        title: "Open Power Menu",
        description: "Show Lock, Sleep, Log Out, Restart, and Shut Down options.",
        keywords: "power menu shutdown restart logout sleep",
        icon_name: "system-shutdown-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::SuspendSystem,
        title: "Sleep / Suspend",
        description: "Put the computer to sleep.",
        keywords: "sleep suspend hibernate standby",
        icon_name: "weather-clear-night-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::RestartSystem,
        title: "Restart Computer",
        description: "Reboot the system cleanly.",
        keywords: "restart reboot power",
        icon_name: "system-reboot-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::ShutdownSystem,
        title: "Shut Down Computer",
        description: "Power off the system.",
        keywords: "shutdown shut down power off halt",
        icon_name: "system-shutdown-symbolic",
    },
    SpotlightCommandDef {
        action: SpotlightCommand::RefreshFileIndex,
        title: "Re-index Desktop & Home Files",
        description: "Refresh Spotlight's background file index immediately.",
        keywords: "reindex refresh index files spotlight rescan",
        icon_name: "view-refresh-symbolic",
    },
];

/// Runs a unified multi-source Spotlight query across all desktop sources.
pub fn run_spotlight_query(
    raw_query: &str,
    filter: SpotlightFilter,
    apps: &[DesktopApp],
    windows: &[WindowInfo],
    workspaces: &[WorkspaceInfo],
    clipboard_entries: &[ClipboardEntry],
    file_index: &FileIndex,
) -> Vec<SpotlightResult> {
    let trimmed = raw_query.trim();

    // Support command prefix `>` and math prefix `=`
    let (effective_filter, effective_query) = if let Some(rest) = trimmed.strip_prefix('>') {
        (SpotlightFilter::Commands, rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix('=') {
        (SpotlightFilter::All, rest.trim())
    } else {
        (filter, trimmed)
    };

    let force_math = trimmed.starts_with('=');
    let q_lower = effective_query.to_lowercase();
    let tokens: Vec<&str> = q_lower.split_whitespace().collect();

    // Empty query: show curated "Quick Jump" view (Open Windows, Top Apps, Recent Files, Quick Commands)
    if effective_query.is_empty() {
        return build_empty_query_suggestions(
            effective_filter,
            apps,
            windows,
            workspaces,
            clipboard_entries,
            file_index,
        );
    }

    let mut all_hits: Vec<SpotlightResult> = Vec::new();

    // 1. Built-in Calculator, Base & Unit Converter
    if matches!(effective_filter, SpotlightFilter::All)
        && let Some((value, detail)) = try_evaluate_math(effective_query, force_math)
    {
        all_hits.push(SpotlightResult {
            title: value.clone(),
            subtitle: format!("{effective_query}  •  {detail}"),
            section: "CALCULATOR",
            score: 1200,
            kind: ResultKind::Calculator {
                expression: effective_query.to_string(),
                value,
                detail,
            },
        });
    }

    // 2. Open Windows across all workspaces
    if matches!(
        effective_filter,
        SpotlightFilter::All | SpotlightFilter::Windows
    ) {
        let mut win_hits: Vec<SpotlightResult> = Vec::new();
        for w in windows {
            let title = w
                .title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Untitled Window");
            let app_id = w.app_id.as_deref().unwrap_or("");
            let ws_idx = workspaces
                .iter()
                .find(|ws| ws.id == w.workspace_id)
                .map(|ws| ws.index + 1)
                .unwrap_or(1);
            let primary_l = title.to_lowercase();
            let secondary_l = format!("{} desktop {} workspace {}", app_id.to_lowercase(), ws_idx, ws_idx);
            if let Some(mut score) = score_multi_token(&primary_l, &secondary_l, &q_lower, &tokens) {
                if !w.minimized {
                    score = score.saturating_add(40);
                }
                let state_tag = if w.focused {
                    "Active"
                } else if w.minimized {
                    "Minimized"
                } else if w.maximized {
                    "Maximized"
                } else {
                    "Open"
                };
                win_hits.push(SpotlightResult {
                    title: title.to_string(),
                    subtitle: format!("Desktop {ws_idx}  •  {state_tag}"),
                    section: "OPEN WINDOWS",
                    score: score.saturating_add(60),
                    kind: ResultKind::Window {
                        window_id: w.id,
                        workspace_index: ws_idx,
                        app_id: app_id.to_string(),
                        title: title.to_string(),
                        minimized: w.minimized,
                        maximized: w.maximized,
                        focused: w.focused,
                        width: w.width,
                        height: w.height,
                    },
                });
            }
        }
        win_hits.sort_by(|a, b| b.score.cmp(&a.score));
        win_hits.truncate(if effective_filter == SpotlightFilter::Windows {
            16
        } else {
            4
        });
        all_hits.extend(win_hits);
    }

    // 3. Installed Applications
    if matches!(
        effective_filter,
        SpotlightFilter::All | SpotlightFilter::Apps
    ) {
        let mut app_hits: Vec<SpotlightResult> = Vec::new();
        for app in apps {
            let name_l = app.name.to_lowercase();
            let mut extra = String::with_capacity(96);
            extra.push_str(&app.id.to_lowercase());
            if let Some(ref g) = app.generic_name {
                extra.push(' ');
                extra.push_str(&g.to_lowercase());
            }
            if let Some(ref c) = app.comment {
                extra.push(' ');
                extra.push_str(&c.to_lowercase());
            }
            extra.push(' ');
            extra.push_str(&app.exec_program.to_lowercase());
            for cat in &app.categories {
                extra.push(' ');
                extra.push_str(&cat.to_lowercase());
            }
            if let Some(score) = score_multi_token(&name_l, &extra, &q_lower, &tokens) {
                let subtitle = app
                    .comment
                    .as_deref()
                    .or(app.generic_name.as_deref())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("Application")
                    .to_string();
                app_hits.push(SpotlightResult {
                    title: app.name.clone(),
                    subtitle,
                    section: "APPLICATIONS",
                    score: score.saturating_add(90),
                    kind: ResultKind::App { app: app.clone() },
                });
            }
        }
        app_hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
        app_hits.truncate(if effective_filter == SpotlightFilter::Apps {
            24
        } else {
            7
        });
        all_hits.extend(app_hits);
    }

    // 4. Files & Folders (indexed $HOME + recent + direct paths)
    if matches!(
        effective_filter,
        SpotlightFilter::All | SpotlightFilter::Files
    ) {
        let limit = if effective_filter == SpotlightFilter::Files {
            28
        } else {
            8
        };
        let file_hits = file_index.search(&q_lower, &tokens, limit);
        all_hits.extend(file_hits);
    }

    // 5. System Settings
    if matches!(
        effective_filter,
        SpotlightFilter::All | SpotlightFilter::Settings
    ) {
        let mut set_hits: Vec<SpotlightResult> = Vec::new();
        for s in SPOTLIGHT_SETTINGS {
            let name_l = s.title.to_lowercase();
            let extra = format!("{} {} {}", s.category_title.to_lowercase(), s.description.to_lowercase(), s.keywords);
            if let Some(score) = score_multi_token(&name_l, &extra, &q_lower, &tokens) {
                set_hits.push(SpotlightResult {
                    title: s.title.to_string(),
                    subtitle: format!("NEON Settings  •  {}", s.category_title),
                    section: "SYSTEM SETTINGS",
                    score: score.saturating_add(30),
                    kind: ResultKind::Setting {
                        category_id: s.category_id,
                        category_title: s.category_title,
                        description: s.description,
                        icon_name: s.icon_name,
                        badge_class: s.badge_class,
                    },
                });
            }
        }
        set_hits.sort_by(|a, b| b.score.cmp(&a.score));
        set_hits.truncate(if effective_filter == SpotlightFilter::Settings {
            15
        } else {
            4
        });
        all_hits.extend(set_hits);
    }

    // 6. Desktop Quick Commands
    if matches!(
        effective_filter,
        SpotlightFilter::All | SpotlightFilter::Commands
    ) {
        let mut cmd_hits: Vec<SpotlightResult> = Vec::new();
        for c in SPOTLIGHT_COMMANDS {
            let name_l = c.title.to_lowercase();
            let extra = format!("{} {}", c.description.to_lowercase(), c.keywords);
            if let Some(score) = score_multi_token(&name_l, &extra, &q_lower, &tokens) {
                cmd_hits.push(SpotlightResult {
                    title: c.title.to_string(),
                    subtitle: c.description.to_string(),
                    section: "COMMANDS",
                    score: score.saturating_add(20),
                    kind: ResultKind::Command {
                        action: c.action,
                        description: c.description,
                        icon_name: c.icon_name,
                    },
                });
            }
        }
        cmd_hits.sort_by(|a, b| b.score.cmp(&a.score));
        cmd_hits.truncate(if effective_filter == SpotlightFilter::Commands {
            20
        } else {
            4
        });
        all_hits.extend(cmd_hits);
    }

    // 7. Clipboard History
    if matches!(
        effective_filter,
        SpotlightFilter::All | SpotlightFilter::Clipboard
    ) {
        let now = now_unix_secs();
        let mut clip_hits: Vec<SpotlightResult> = Vec::new();
        for entry in clipboard_entries {
            let prev_l = entry.preview.to_lowercase();
            let text_l = entry.text.to_lowercase();
            if let Some(score) = score_multi_token(&prev_l, &text_l, &q_lower, &tokens) {
                let age = format_relative_age(entry.copied_at_unix, now);
                clip_hits.push(SpotlightResult {
                    title: entry.preview.clone(),
                    subtitle: format!("Clipboard  •  {age}  •  {} chars", entry.char_count),
                    section: "CLIPBOARD",
                    score: score.saturating_sub(40),
                    kind: ResultKind::Clipboard {
                        text: entry.text.clone(),
                        preview: entry.preview.clone(),
                        age,
                        line_count: entry.line_count,
                        char_count: entry.char_count,
                        pinned: entry.pinned,
                    },
                });
            }
        }
        clip_hits.sort_by(|a, b| b.score.cmp(&a.score));
        clip_hits.truncate(if effective_filter == SpotlightFilter::Clipboard {
            18
        } else {
            3
        });
        all_hits.extend(clip_hits);
    }

    // Group & order cleanly: Promote highest-scoring result to "TOP HIT" in All mode!
    let mut final_list: Vec<SpotlightResult> = Vec::new();
    if effective_filter == SpotlightFilter::All && !all_hits.is_empty() {
        if let Some((best_idx, _)) = all_hits
            .iter()
            .enumerate()
            .max_by_key(|(_, r)| r.score)
        {
            let mut top = all_hits.remove(best_idx);
            if top.section != "CALCULATOR" {
                top.section = "TOP HIT";
            }
            final_list.push(top);
        }
        let section_order = [
            "CALCULATOR",
            "APPLICATIONS",
            "OPEN WINDOWS",
            "FILES & FOLDERS",
            "SYSTEM SETTINGS",
            "COMMANDS",
            "CLIPBOARD",
        ];
        for sec in section_order {
            let mut bucket: Vec<SpotlightResult> = Vec::new();
            let mut remaining = Vec::new();
            for item in all_hits {
                if item.section == sec {
                    bucket.push(item);
                } else {
                    remaining.push(item);
                }
            }
            all_hits = remaining;
            bucket.sort_by(|a, b| b.score.cmp(&a.score));
            final_list.extend(bucket);
        }
    } else {
        all_hits.sort_by(|a, b| b.score.cmp(&a.score));
        final_list = all_hits;
    }

    // 8. Direct URL or Web Search fallback (always available in All mode)
    if effective_filter == SpotlightFilter::All && effective_query.len() >= 2 && !force_math {
        if let Some(url) = detect_direct_url(effective_query) {
            final_list.push(SpotlightResult {
                title: format!("Open {effective_query}"),
                subtitle: format!("Open URL in default browser  •  {url}"),
                section: "WEB",
                score: 250,
                kind: ResultKind::Web {
                    query: effective_query.to_string(),
                    url,
                    is_direct_url: true,
                },
            });
        } else {
            let encoded = percent_encode_query(effective_query);
            final_list.push(SpotlightResult {
                title: format!("Search the web for “{effective_query}”"),
                subtitle: "Open search results in your default browser".to_string(),
                section: "WEB",
                score: 100,
                kind: ResultKind::Web {
                    query: effective_query.to_string(),
                    url: format!("https://www.google.com/search?q={encoded}"),
                    is_direct_url: false,
                },
            });
        }
    }

    final_list
}

fn build_empty_query_suggestions(
    filter: SpotlightFilter,
    apps: &[DesktopApp],
    windows: &[WindowInfo],
    workspaces: &[WorkspaceInfo],
    clipboard_entries: &[ClipboardEntry],
    file_index: &FileIndex,
) -> Vec<SpotlightResult> {
    let mut out = Vec::new();

    if matches!(filter, SpotlightFilter::All | SpotlightFilter::Windows) {
        for w in windows.iter().take(if filter == SpotlightFilter::Windows { 16 } else { 3 }) {
            let title = w
                .title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Untitled Window");
            let app_id = w.app_id.as_deref().unwrap_or("");
            let ws_idx = workspaces
                .iter()
                .find(|ws| ws.id == w.workspace_id)
                .map(|ws| ws.index + 1)
                .unwrap_or(1);
            out.push(SpotlightResult {
                title: title.to_string(),
                subtitle: format!("Desktop {ws_idx}  •  Open Window"),
                section: "OPEN WINDOWS",
                score: 900,
                kind: ResultKind::Window {
                    window_id: w.id,
                    workspace_index: ws_idx,
                    app_id: app_id.to_string(),
                    title: title.to_string(),
                    minimized: w.minimized,
                    maximized: w.maximized,
                    focused: w.focused,
                    width: w.width,
                    height: w.height,
                },
            });
        }
    }

    if matches!(filter, SpotlightFilter::All | SpotlightFilter::Apps) {
        let limit = if filter == SpotlightFilter::Apps { 24 } else { 4 };
        for app in apps.iter().take(limit) {
            let subtitle = app
                .comment
                .as_deref()
                .or(app.generic_name.as_deref())
                .unwrap_or("Application")
                .to_string();
            out.push(SpotlightResult {
                title: app.name.clone(),
                subtitle,
                section: "APPLICATIONS",
                score: 800,
                kind: ResultKind::App { app: app.clone() },
            });
        }
    }

    if matches!(filter, SpotlightFilter::All | SpotlightFilter::Files) {
        let limit = if filter == SpotlightFilter::Files { 20 } else { 4 };
        out.extend(file_index.search("", &[], limit));
    }

    if filter == SpotlightFilter::Settings {
        for s in SPOTLIGHT_SETTINGS {
            out.push(SpotlightResult {
                title: s.title.to_string(),
                subtitle: format!("NEON Settings  •  {}", s.category_title),
                section: "SYSTEM SETTINGS",
                score: 700,
                kind: ResultKind::Setting {
                    category_id: s.category_id,
                    category_title: s.category_title,
                    description: s.description,
                    icon_name: s.icon_name,
                    badge_class: s.badge_class,
                },
            });
        }
    }

    if filter == SpotlightFilter::Commands {
        for c in SPOTLIGHT_COMMANDS {
            out.push(SpotlightResult {
                title: c.title.to_string(),
                subtitle: c.description.to_string(),
                section: "COMMANDS",
                score: 700,
                kind: ResultKind::Command {
                    action: c.action,
                    description: c.description,
                    icon_name: c.icon_name,
                },
            });
        }
    }

    if filter == SpotlightFilter::Clipboard {
        let now = now_unix_secs();
        for entry in clipboard_entries.iter().take(18) {
            let age = format_relative_age(entry.copied_at_unix, now);
            out.push(SpotlightResult {
                title: entry.preview.clone(),
                subtitle: format!("Clipboard  •  {age}  •  {} chars", entry.char_count),
                section: "CLIPBOARD",
                score: 700,
                kind: ResultKind::Clipboard {
                    text: entry.text.clone(),
                    preview: entry.preview.clone(),
                    age,
                    line_count: entry.line_count,
                    char_count: entry.char_count,
                    pinned: entry.pinned,
                },
            });
        }
    }

    out
}

/// Multi-token fuzzy matcher returning a ranked score (`Some(score)` if all tokens match).
fn score_multi_token(
    primary_lower: &str,
    secondary_lower: &str,
    full_query: &str,
    tokens: &[&str],
) -> Option<u32> {
    if tokens.is_empty() {
        return None;
    }

    if primary_lower == full_query {
        return Some(1000);
    }
    if primary_lower.starts_with(full_query) {
        let brevity_bonus = 60u32.saturating_sub(primary_lower.len() as u32);
        return Some(880 + brevity_bonus);
    }

    let mut total = 0u32;
    let mut matched_primary = 0u32;

    for &tok in tokens {
        if let Some(p_score) = score_single_token(primary_lower, tok) {
            total += p_score;
            matched_primary += 1;
        } else if let Some(s_score) = score_single_token(secondary_lower, tok) {
            total += (s_score * 55) / 100;
        } else {
            return None;
        }
    }

    let avg = total / (tokens.len() as u32);
    let primary_bonus = if matched_primary as usize == tokens.len() {
        70
    } else {
        0
    };
    Some(avg + primary_bonus)
}

fn score_single_token(haystack: &str, needle: &str) -> Option<u32> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack == needle {
        return Some(900);
    }
    if haystack.starts_with(needle) {
        return Some(780);
    }
    if let Some(pos) = haystack.find(needle) {
        let prev_is_sep = haystack[..pos]
            .chars()
            .next_back()
            .is_some_and(|c| !c.is_alphanumeric());
        if prev_is_sep {
            return Some(700u32.saturating_sub((pos as u32).min(120)));
        }
        return Some(560u32.saturating_sub((pos as u32).min(140)));
    }

    // Tight subsequence fuzzy match (e.g. "gch" -> "google chrome", "nset" -> "neon settings")
    if needle.len() < 2 {
        return None;
    }
    let mut h_chars = haystack.char_indices().peekable();
    let mut prev_is_boundary = true;
    let mut first_pos: Option<usize> = None;
    let mut last_pos = 0usize;
    let mut boundary_hits = 0u32;
    let mut consecutive = 0u32;

    for nc in needle.chars() {
        let mut found = None;
        for (idx, hc) in h_chars.by_ref() {
            if hc == nc {
                found = Some((idx, prev_is_boundary));
                prev_is_boundary = !hc.is_alphanumeric();
                break;
            }
            prev_is_boundary = !hc.is_alphanumeric();
        }
        let (idx, at_boundary) = found?;
        if let Some(_first) = first_pos {
            if idx == last_pos + 1 {
                consecutive += 1;
            }
        } else {
            first_pos = Some(idx);
        }
        if at_boundary {
            boundary_hits += 1;
        }
        last_pos = idx;
    }

    let span = last_pos.saturating_sub(first_pos.unwrap_or(0)) + 1;
    // Reject overly scattered fuzzy matches to avoid noisy results
    if span > needle.len() * 5 + 4 {
        return None;
    }
    let score = 310 + boundary_hits * 35 + consecutive * 18;
    Some(score.saturating_sub((span as u32) * 4))
}

fn detect_direct_url(q: &str) -> Option<String> {
    if q.contains(' ') {
        return None;
    }
    if q.starts_with("https://") || q.starts_with("http://") {
        return Some(q.to_string());
    }
    if q.starts_with("localhost:") {
        return Some(format!("http://{q}"));
    }
    let tlds = [
        ".com", ".org", ".net", ".io", ".dev", ".app", ".ai", ".edu", ".gov", ".co", ".in",
    ];
    let lower = q.to_lowercase();
    if tlds.iter().any(|tld| lower.ends_with(tld) || lower.contains(&format!("{tld}/")))
        && q.len() >= 4
    {
        return Some(format!("https://{q}"));
    }
    None
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Formats human-readable file metadata (kind, size, modified time) for Quick Look preview.
pub fn read_file_quick_info(path: &Path) -> (String, String, String) {
    let meta = fs::metadata(path).ok();
    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let kind = if is_dir {
        "Folder".to_string()
    } else {
        match path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .as_deref()
        {
            Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp") => "Image".to_string(),
            Some("mp4" | "mkv" | "webm" | "mov" | "avi") => "Video".to_string(),
            Some("mp3" | "wav" | "flac" | "ogg" | "m4a") => "Audio".to_string(),
            Some("pdf") => "PDF Document".to_string(),
            Some("rs") => "Rust Source".to_string(),
            Some("c" | "h") => "C Source".to_string(),
            Some("py") => "Python Script".to_string(),
            Some("js" | "ts" | "tsx" | "jsx") => "TypeScript / JS".to_string(),
            Some("toml" | "yaml" | "yml" | "json" | "ini") => "Configuration".to_string(),
            Some("md" | "txt") => "Text Document".to_string(),
            Some("sh" | "bash" | "zsh") => "Shell Script".to_string(),
            Some("zip" | "tar" | "gz" | "xz" | "7z" | "rar") => "Archive".to_string(),
            Some(ext) => format!("{} File", ext.to_uppercase()),
            None => "File".to_string(),
        }
    };

    let size_str = if is_dir {
        let count = fs::read_dir(path).map(|rd| rd.take(500).count()).unwrap_or(0);
        if count >= 500 {
            "500+ items".to_string()
        } else if count == 1 {
            "1 item".to_string()
        } else {
            format!("{count} items")
        }
    } else if let Some(len) = meta.as_ref().map(|m| m.len()) {
        format_bytes(len)
    } else {
        "—".to_string()
    };

    let modified_str = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|n| n.as_secs())
                .unwrap_or(d.as_secs());
            format_relative_age(d.as_secs(), now)
        })
        .unwrap_or_else(|| "—".to_string());

    (kind, size_str, modified_str)
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn is_previewable_image(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg")
    )
}

pub fn read_text_preview(path: &Path) -> Option<String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase());
    let allowed = matches!(
        ext.as_deref(),
        Some(
            "rs" | "c"
                | "h"
                | "cpp"
                | "hpp"
                | "py"
                | "js"
                | "ts"
                | "tsx"
                | "jsx"
                | "json"
                | "toml"
                | "yaml"
                | "yml"
                | "md"
                | "txt"
                | "sh"
                | "css"
                | "html"
                | "xml"
                | "blp"
                | "conf"
                | "ini"
                | "log"
                | "desktop"
                | "service"
                | "meson"
        )
    ) || matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("Makefile" | "Dockerfile" | "README" | "LICENSE" | ".gitignore")
    );
    if !allowed {
        return None;
    }
    let meta = fs::metadata(path).ok()?;
    if meta.len() > 256 * 1024 {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let mut lines = Vec::new();
    for line in raw.lines().take(13) {
        let trimmed: String = line.chars().take(46).collect();
        lines.push(trimmed);
    }
    if lines.is_empty() {
        return None;
    }
    Some(lines.join("\n"))
}

// ============================================================================
// Built-in Math, Percentage, Hex/Bin, & Unit Converter
// ============================================================================

/// Evaluates math expressions, percentages, hex/bin literals, and unit conversions.
pub fn try_evaluate_math(raw: &str, force: bool) -> Option<(String, String)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    // 1. Base conversion: "255 to hex", "0xff to dec", "42 to bin"
    if let Some(res) = try_base_conversion(s) {
        return Some(res);
    }

    // 2. Unit conversion: "100 km to mi", "72 f to c", "1024 mb to gb"
    if let Some(res) = try_unit_conversion(s) {
        return Some(res);
    }

    // 3. Percentage phrase: "15% of 240"
    let lower = s.to_lowercase();
    if let Some((lhs, rhs)) = lower.split_once("% of ")
        && let (Ok(pct), Ok(base)) = (lhs.trim().parse::<f64>(), rhs.trim().parse::<f64>())
    {
        let val = (pct / 100.0) * base;
        return Some((format_number(val), format!("{pct}% of {base}")));
    }

    // 4. Standalone hex/bin literal: "0xff", "0b10110"
    if let Some(hex) = lower.strip_prefix("0x")
        && !hex.is_empty()
        && hex.chars().all(|c| c.is_ascii_hexdigit())
        && let Ok(n) = u64::from_str_radix(hex, 16)
    {
        return Some((
            n.to_string(),
            format!("Hex 0x{}  •  Bin 0b{:b}", hex.to_uppercase(), n),
        ));
    }
    if let Some(bin) = lower.strip_prefix("0b")
        && !bin.is_empty()
        && bin.chars().all(|c| c == '0' || c == '1')
        && let Ok(n) = u64::from_str_radix(bin, 2)
    {
        return Some((n.to_string(), format!("Bin 0b{bin}  •  Hex 0x{n:X}")));
    }

    // 5. General arithmetic expression: require an operator, function, or `=` prefix
    let has_op_or_fn = s.contains('+')
        || s.contains('-')
        || s.contains('*')
        || s.contains('/')
        || s.contains('^')
        || s.contains('%')
        || s.contains('(')
        || lower.starts_with("sqrt")
        || lower.starts_with("sin")
        || lower.starts_with("cos")
        || lower.starts_with("tan")
        || lower.starts_with("log")
        || lower.starts_with("ln")
        || lower.starts_with("abs");

    if !force && !has_op_or_fn {
        return None;
    }

    // Reject filenames/dates with hyphens like "2026-11-22" or words with hyphens unless `=` forced
    if !force && s.chars().filter(|&c| c == '-').count() >= 2 && !s.contains(' ') {
        return None;
    }

    let mut parser = MathParser::new(s);
    let val = parser.parse_expr()?;
    parser.skip_ws();
    if !parser.is_eof() || !val.is_finite() {
        return None;
    }
    Some((format_number(val), "Calculator  •  Press Enter to copy".to_string()))
}

fn try_base_conversion(s: &str) -> Option<(String, String)> {
    let lower = s.to_lowercase();
    let (lhs, target) = lower
        .split_once(" to ")
        .or_else(|| lower.split_once(" in "))?;
    let lhs = lhs.trim();
    let target = target.trim();
    let val: u64 = if let Some(h) = lhs.strip_prefix("0x") {
        u64::from_str_radix(h, 16).ok()?
    } else if let Some(b) = lhs.strip_prefix("0b") {
        u64::from_str_radix(b, 2).ok()?
    } else {
        lhs.parse::<u64>().ok()?
    };

    match target {
        "hex" | "hexadecimal" => Some((format!("0x{val:X}"), format!("Decimal {val} in Hexadecimal"))),
        "bin" | "binary" => Some((format!("0b{val:b}"), format!("Decimal {val} in Binary"))),
        "oct" | "octal" => Some((format!("0o{val:o}"), format!("Decimal {val} in Octal"))),
        "dec" | "decimal" => Some((val.to_string(), format!("{lhs} in Decimal"))),
        _ => None,
    }
}

fn try_unit_conversion(s: &str) -> Option<(String, String)> {
    let lower = s.to_lowercase();
    let (lhs, rhs) = lower
        .split_once(" to ")
        .or_else(|| lower.split_once(" in "))?;
    let lhs = lhs.trim();
    let to_unit = rhs.trim();

    // Split numeric prefix from unit suffix (handles both "100 km" and "100km")
    let num_end = lhs
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .unwrap_or(lhs.len());
    if num_end == 0 || num_end == lhs.len() {
        return None;
    }
    let amount: f64 = lhs[..num_end].trim().parse().ok()?;
    let from_unit = lhs[num_end..].trim();

    // Temperature
    if let Some((out, label)) = convert_temperature(amount, from_unit, to_unit) {
        return Some((format!("{} {label}", format_number(out)), "Temperature Conversion".into()));
    }
    // Length (meters base)
    if let (Some((f_mul, _)), Some((t_mul, t_lbl))) = (length_to_m(from_unit), length_to_m(to_unit)) {
        let out = amount * f_mul / t_mul;
        return Some((format!("{} {t_lbl}", format_number(out)), "Length Conversion".into()));
    }
    // Weight (grams base)
    if let (Some((f_mul, _)), Some((t_mul, t_lbl))) = (mass_to_g(from_unit), mass_to_g(to_unit)) {
        let out = amount * f_mul / t_mul;
        return Some((format!("{} {t_lbl}", format_number(out)), "Weight Conversion".into()));
    }
    // Digital storage (bytes base, binary IEC & decimal)
    if let (Some((f_mul, _)), Some((t_mul, t_lbl))) = (data_to_bytes(from_unit), data_to_bytes(to_unit)) {
        let out = amount * f_mul / t_mul;
        return Some((format!("{} {t_lbl}", format_number(out)), "Storage Conversion".into()));
    }
    // Time (seconds base)
    if let (Some((f_mul, _)), Some((t_mul, t_lbl))) = (time_to_sec(from_unit), time_to_sec(to_unit)) {
        let out = amount * f_mul / t_mul;
        return Some((format!("{} {t_lbl}", format_number(out)), "Time Conversion".into()));
    }
    None
}

fn convert_temperature(v: f64, from: &str, to: &str) -> Option<(f64, &'static str)> {
    let c = match from {
        "c" | "°c" | "celsius" => v,
        "f" | "°f" | "fahrenheit" => (v - 32.0) * 5.0 / 9.0,
        "k" | "kelvin" => v - 273.15,
        _ => return None,
    };
    match to {
        "c" | "°c" | "celsius" => Some((c, "°C")),
        "f" | "°f" | "fahrenheit" => Some((c * 9.0 / 5.0 + 32.0, "°F")),
        "k" | "kelvin" => Some((c + 273.15, "K")),
        _ => None,
    }
}

fn length_to_m(u: &str) -> Option<(f64, &'static str)> {
    match u {
        "mm" | "millimeter" | "millimeters" => Some((0.001, "mm")),
        "cm" | "centimeter" | "centimeters" => Some((0.01, "cm")),
        "m" | "meter" | "meters" => Some((1.0, "m")),
        "km" | "kilometer" | "kilometers" => Some((1000.0, "km")),
        "in" | "inch" | "inches" => Some((0.0254, "in")),
        "ft" | "foot" | "feet" => Some((0.3048, "ft")),
        "yd" | "yard" | "yards" => Some((0.9144, "yd")),
        "mi" | "mile" | "miles" => Some((1609.344, "mi")),
        _ => None,
    }
}

fn mass_to_g(u: &str) -> Option<(f64, &'static str)> {
    match u {
        "mg" | "milligram" | "milligrams" => Some((0.001, "mg")),
        "g" | "gram" | "grams" => Some((1.0, "g")),
        "kg" | "kilogram" | "kilograms" => Some((1000.0, "kg")),
        "oz" | "ounce" | "ounces" => Some((28.349_523_125, "oz")),
        "lb" | "lbs" | "pound" | "pounds" => Some((453.592_37, "lb")),
        _ => None,
    }
}

fn data_to_bytes(u: &str) -> Option<(f64, &'static str)> {
    match u {
        "b" | "byte" | "bytes" => Some((1.0, "B")),
        "kb" | "kib" => Some((1024.0, "KB")),
        "mb" | "mib" => Some((1024.0 * 1024.0, "MB")),
        "gb" | "gib" => Some((1024.0 * 1024.0 * 1024.0, "GB")),
        "tb" | "tib" => Some((1024.0 * 1024.0 * 1024.0 * 1024.0, "TB")),
        _ => None,
    }
}

fn time_to_sec(u: &str) -> Option<(f64, &'static str)> {
    match u {
        "ms" | "millisecond" | "milliseconds" => Some((0.001, "ms")),
        "s" | "sec" | "second" | "seconds" => Some((1.0, "s")),
        "min" | "mins" | "minute" | "minutes" => Some((60.0, "min")),
        "h" | "hr" | "hrs" | "hour" | "hours" => Some((3600.0, "hr")),
        "d" | "day" | "days" => Some((86400.0, "days")),
        _ => None,
    }
}

fn format_number(val: f64) -> String {
    if (val - val.round()).abs() < 1e-10 && val.abs() < 1e15 {
        format!("{}", val.round() as i64)
    } else {
        let s = format!("{val:.6}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

struct MathParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MathParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Option<f64> {
        let mut left = self.parse_term()?;
        while let Some(op) = self.peek() {
            if op == b'+' || op == b'-' {
                self.pos += 1;
                let right = self.parse_term()?;
                // Handle "200 + 18%" or "200 - 15%"
                if self.peek() == Some(b'%') {
                    self.pos += 1;
                    let delta = left * (right / 100.0);
                    left = if op == b'+' { left + delta } else { left - delta };
                } else {
                    left = if op == b'+' { left + right } else { left - right };
                }
            } else {
                break;
            }
        }
        Some(left)
    }

    fn parse_term(&mut self) -> Option<f64> {
        let mut left = self.parse_power()?;
        while let Some(op) = self.peek() {
            if op == b'%' {
                // Distinguish modulo (`17 % 5`) from postfix percentage (`200 + 18%`).
                let mut look = self.pos + 1;
                while look < self.bytes.len() && self.bytes[look].is_ascii_whitespace() {
                    look += 1;
                }
                let has_rhs = self.bytes.get(look).is_some_and(|&b| {
                    b.is_ascii_digit() || b == b'(' || b == b'.' || b.is_ascii_alphabetic()
                });
                if !has_rhs {
                    break;
                }
            }
            if op == b'*' || op == b'/' || op == b'%' {
                self.pos += 1;
                let right = self.parse_power()?;
                left = match op {
                    b'*' => left * right,
                    b'/' => {
                        if right == 0.0 {
                            return None;
                        }
                        left / right
                    }
                    b'%' => {
                        if right == 0.0 {
                            return None;
                        }
                        left % right
                    }
                    _ => unreachable!(),
                };
            } else {
                break;
            }
        }
        Some(left)
    }

    fn parse_power(&mut self) -> Option<f64> {
        let base = self.parse_unary()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            let exp = self.parse_power()?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.parse_unary()
            }
            Some(b'-') => {
                self.pos += 1;
                Some(-self.parse_unary()?)
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Option<f64> {
        self.skip_ws();
        let ch = *self.bytes.get(self.pos)?;
        if ch == b'(' {
            self.pos += 1;
            let val = self.parse_expr()?;
            if self.peek() != Some(b')') {
                return None;
            }
            self.pos += 1;
            return Some(val);
        }

        if ch.is_ascii_alphabetic() {
            let start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphanumeric() {
                self.pos += 1;
            }
            let ident = std::str::from_utf8(&self.bytes[start..self.pos])
                .ok()?
                .to_lowercase();
            return match ident.as_str() {
                "pi" => Some(std::f64::consts::PI),
                "e" => Some(std::f64::consts::E),
                "tau" => Some(std::f64::consts::TAU),
                fn_name => {
                    if self.peek() != Some(b'(') {
                        return None;
                    }
                    self.pos += 1;
                    let arg1 = self.parse_expr()?;
                    let arg2 = if self.peek() == Some(b',') {
                        self.pos += 1;
                        Some(self.parse_expr()?)
                    } else {
                        None
                    };
                    if self.peek() != Some(b')') {
                        return None;
                    }
                    self.pos += 1;
                    match fn_name {
                        "sqrt" => Some(arg1.sqrt()),
                        "abs" => Some(arg1.abs()),
                        "sin" => Some(arg1.sin()),
                        "cos" => Some(arg1.cos()),
                        "tan" => Some(arg1.tan()),
                        "ln" => Some(arg1.ln()),
                        "log" | "log10" => Some(arg1.log10()),
                        "log2" => Some(arg1.log2()),
                        "exp" => Some(arg1.exp()),
                        "floor" => Some(arg1.floor()),
                        "ceil" => Some(arg1.ceil()),
                        "round" => Some(arg1.round()),
                        "pow" => Some(arg1.powf(arg2?)),
                        "min" => Some(arg1.min(arg2?)),
                        "max" => Some(arg1.max(arg2?)),
                        _ => None,
                    }
                }
            };
        }

        // Number literal (supports commas like 1,000 and decimals)
        let start = self.pos;
        let mut has_digit = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() {
                has_digit = true;
                self.pos += 1;
            } else if b == b'.' || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if !has_digit {
            return None;
        }
        let cleaned: String = std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()?
            .chars()
            .filter(|&c| c != ',')
            .collect();
        cleaned.parse::<f64>().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn math_expressions_and_conversions_work() {
        assert_eq!(try_evaluate_math("2 + 3 * 4", false).unwrap().0, "14");
        assert_eq!(try_evaluate_math("(2 + 3) * 4", false).unwrap().0, "20");
        assert_eq!(try_evaluate_math("2^10", false).unwrap().0, "1024");
        assert_eq!(try_evaluate_math("sqrt(144)", false).unwrap().0, "12");
        assert_eq!(try_evaluate_math("15% of 240", false).unwrap().0, "36");
        assert_eq!(try_evaluate_math("200 + 18%", false).unwrap().0, "236");
        assert_eq!(try_evaluate_math("255 to hex", false).unwrap().0, "0xFF");
        assert_eq!(try_evaluate_math("0xff", false).unwrap().0, "255");
        assert_eq!(try_evaluate_math("1024 mb to gb", false).unwrap().0, "1 GB");
        assert_eq!(try_evaluate_math("100 c to f", false).unwrap().0, "212 °F");
        assert!(try_evaluate_math("2026-11-22", false).is_none());
        assert!(try_evaluate_math("firefox", false).is_none());
    }

    #[test]
    fn fuzzy_matching_ranks_prefixes_above_subsequences() {
        let p1 = score_multi_token("google chrome", "browser", "chr", &["chr"]).unwrap();
        let p2 = score_multi_token("google chrome", "browser", "gch", &["gch"]).unwrap();
        assert!(p1 > p2);
    }
}
