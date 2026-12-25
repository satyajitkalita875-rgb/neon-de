//! Streamlined NEON DE Settings categories (only genuine, working desktop settings)
//! and macOS-style Back/Forward navigation history.

/// Sidebar category descriptor with macOS colorful rounded icon badge styling.
#[derive(Debug, Clone, Copy)]
pub struct CategoryDef {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub icon: &'static str,
    pub badge_class: &'static str,
    pub group: u8,
    pub keywords: &'static str,
}

/// Main scrollable sidebar categories (15 working sections; `profile` & `about` are pinned).
pub const SIDEBAR_CATEGORIES: &[CategoryDef] = &[
    // Group 0: Connectivity
    CategoryDef {
        id: "network",
        title: "Wi-Fi & Network",
        description: "Manage Wi-Fi networks, Ethernet, IP/DNS details, and saved connections.",
        icon: "network-wireless-symbolic",
        badge_class: "nav-badge-blue",
        group: 0,
        keywords: "wifi wi-fi ethernet internet ip dns vpn networkmanager",
    },
    CategoryDef {
        id: "bluetooth",
        title: "Bluetooth",
        description: "Discover, pair, and manage wireless Bluetooth devices via BlueZ.",
        icon: "bluetooth-active-symbolic",
        badge_class: "nav-badge-blue",
        group: 0,
        keywords: "wireless headphones speaker mouse keyboard pair scan bluez",
    },
    // Group 1: Personalization & Desktop
    CategoryDef {
        id: "appearance",
        title: "Appearance",
        description: "Theme mode, accent color, wallpaper, glass blur, cursor, icons, and fonts.",
        icon: "preferences-desktop-appearance-symbolic",
        badge_class: "nav-badge-violet",
        group: 1,
        keywords: "theme dark light auto accent color wallpaper icon gtk cursor pointer font blur contrast",
    },
    CategoryDef {
        id: "desktop",
        title: "Desktop",
        description: "Desktop icons, top bar visibility, smart hide, opacity, clock, and workspaces button.",
        icon: "user-desktop-symbolic",
        badge_class: "nav-badge-teal",
        group: 1,
        keywords: "desktop icons top bar topbar panel smart hide opacity clock workspaces menu bar",
    },
    CategoryDef {
        id: "dock",
        title: "Dock & Taskbar",
        description: "Panel layout, Dynamic Island, dock position, icon size, magnification, and visibility.",
        icon: "view-app-grid-symbolic",
        badge_class: "nav-badge-sky",
        group: 1,
        keywords: "dock taskbar panel mode combined bottom dynamic island position icon size height magnification scale zoom animation auto hide smart hide opacity",
    },
    CategoryDef {
        id: "control_center",
        title: "Control Center",
        description: "Choose which modules, sliders, and quick-toggle tiles appear in Quick Settings.",
        icon: "preferences-system-symbolic",
        badge_class: "nav-badge-slate",
        group: 1,
        keywords: "control center quick settings qs tile tiles customize add remove airplane hotspot focus dnd dark mode record displays low power mic tiling layout media brightness volume battery notifications",
    },
    CategoryDef {
        id: "effects",
        title: "Motion & Effects",
        description: "Animation quality presets, speed, reduced motion, spring transitions, and window borders.",
        icon: "starred-symbolic",
        badge_class: "nav-badge-indigo",
        group: 1,
        keywords: "motion effects animations preset performance balanced visual reduced speed spring dock borders inactive opacity",
    },
    CategoryDef {
        id: "windows",
        title: "Windows & Tiling",
        description: "Auto-tiling layouts, edge snapping, snap layouts bar, focus policy, and titlebar buttons.",
        icon: "view-grid-symbolic",
        badge_class: "nav-badge-blue",
        group: 1,
        keywords: "windows tiling auto-tiling hyprland dwindle master stack snap layouts bar edge gap focus mouse traffic lights buttons",
    },
    // Group 2: Hardware
    CategoryDef {
        id: "displays",
        title: "Displays",
        description: "Monitor arrangement, brightness, fractional scaling, rotation, and primary display.",
        icon: "video-display-symbolic",
        badge_class: "nav-badge-teal",
        group: 2,
        keywords: "monitor display screen brightness resolution refresh scale rotation primary",
    },
    CategoryDef {
        id: "sound",
        title: "Sound",
        description: "PipeWire output devices, microphones, per-app volume streams, and speaker test.",
        icon: "audio-speakers-symbolic",
        badge_class: "nav-badge-pink",
        group: 2,
        keywords: "audio volume speakers headphones microphone pipewire wireplumber mute test",
    },
    CategoryDef {
        id: "power",
        title: "Battery & Power",
        description: "Battery health, power profiles, and session power controls.",
        icon: "battery-good-symbolic",
        badge_class: "nav-badge-green",
        group: 2,
        keywords: "battery energy profile saver balanced performance lock sleep suspend logout restart shutdown",
    },
    CategoryDef {
        id: "storage",
        title: "Storage & Printers",
        description: "Mounted disks, removable drive ejection, printers, and printing preferences.",
        icon: "drive-harddisk-symbolic",
        badge_class: "nav-badge-gray",
        group: 2,
        keywords: "storage disk drive partition mount usb eject printer printers printing preferences photo paper glossy matte luster borderless quality color grayscale duplex test page queue cups",
    },
    // Group 3: Apps & System
    CategoryDef {
        id: "privacy",
        title: "Privacy & Security",
        description: "App permissions, camera, microphone, screen recording, firewall, auto-lock, and account password.",
        icon: "security-high-symbolic",
        badge_class: "nav-badge-blue",
        group: 3,
        keywords: "privacy security permissions firewall ufw camera webcam microphone screen recording obs files folders flatpak portal location notifications auto lock password change luks encryption filevault apparmor secure boot keyring clipboard recent files",
    },
    CategoryDef {
        id: "applications",
        title: "Applications",
        description: "Default XDG applications, Login Items (Autostart), and installed apps.",
        icon: "system-software-install-symbolic",
        badge_class: "nav-badge-orange",
        group: 3,
        keywords: "applications default browser email file manager terminal media player startup autostart login items",
    },
    CategoryDef {
        id: "shortcuts",
        title: "Keyboard Shortcuts",
        description: "Active NEON DE compositor keyboard shortcuts reference.",
        icon: "preferences-desktop-keyboard-shortcuts-symbolic",
        badge_class: "nav-badge-slate",
        group: 3,
        keywords: "shortcuts keybindings hotkeys super alt workspace screenshot terminal lock",
    },
    CategoryDef {
        id: "datetime",
        title: "Date & Time",
        description: "Automatic network time (NTP), IANA timezone, and system locale.",
        icon: "preferences-system-time-symbolic",
        badge_class: "nav-badge-red",
        group: 3,
        keywords: "date time clock timezone ntp language locale timedated",
    },
];

/// Pinned top Apple-Account / iCloud-style User Profile category.
pub const PROFILE_CATEGORY: CategoryDef = CategoryDef {
    id: "profile",
    title: "NEON Profile",
    description: "Create your profile, pick your photo, and sync your avatar to the lock screen.",
    icon: "avatar-default-symbolic",
    badge_class: "nav-badge-blue",
    group: 0,
    keywords: "profile account user icloud apple id avatar photo picture face lock screen sddm name",
};

/// Pinned bottom category in the sidebar ("About NEON DE").
pub const ABOUT_CATEGORY: CategoryDef = CategoryDef {
    id: "about",
    title: "About NEON DE",
    description: "System version, hardware overview, compositor telemetry, and config backup.",
    icon: "computer-symbolic",
    badge_class: "nav-badge-indigo",
    group: 99,
    keywords: "about neon de system hardware cpu gpu memory diagnostics backup export import reset",
};

/// Finds any category (including pinned `profile` / `about` and graceful aliases for legacy ids).
pub fn find_category(id: &str) -> Option<&'static CategoryDef> {
    let normalized = match id {
        "system" | "updates" => "about",
        "account" | "icloud" | "users" => "profile",
        "startup" => "applications",
        "accessibility" | "input" | "mouse" | "keyboard" | "touchpad" | "notifications" => {
            "appearance"
        }
        "privacy" | "security" | "privacy_security" | "firewall" | "password" => "privacy",
        other => other,
    };
    if normalized == PROFILE_CATEGORY.id {
        return Some(&PROFILE_CATEGORY);
    }
    if normalized == ABOUT_CATEGORY.id {
        return Some(&ABOUT_CATEGORY);
    }
    SIDEBAR_CATEGORIES.iter().find(|c| c.id == normalized)
}

/// macOS-style Back/Forward navigation history.
#[derive(Debug, Default)]
pub struct NavigationHistory {
    entries: Vec<String>,
    cursor: Option<usize>,
}

impl NavigationHistory {
    pub fn visit(&mut self, category_id: &str) {
        if let Some(idx) = self.cursor {
            if self.entries.get(idx).map(String::as_str) == Some(category_id) {
                return;
            }
            self.entries.truncate(idx + 1);
        }
        self.entries.push(category_id.to_string());
        if self.entries.len() > 64 {
            self.entries.remove(0);
        }
        self.cursor = Some(self.entries.len() - 1);
    }

    pub fn can_go_back(&self) -> bool {
        self.cursor.is_some_and(|i| i > 0)
    }

    pub fn can_go_forward(&self) -> bool {
        self.cursor.is_some_and(|i| i + 1 < self.entries.len())
    }

    pub fn go_back(&mut self) -> Option<String> {
        let idx = self.cursor?;
        if idx == 0 {
            return None;
        }
        self.cursor = Some(idx - 1);
        self.entries.get(idx - 1).cloned()
    }

    pub fn go_forward(&mut self) -> Option<String> {
        let idx = self.cursor?;
        if idx + 1 >= self.entries.len() {
            return None;
        }
        self.cursor = Some(idx + 1);
        self.entries.get(idx + 1).cloned()
    }

    #[cfg(test)]
    pub fn current(&self) -> Option<&str> {
        self.cursor
            .and_then(|i| self.entries.get(i))
            .map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_17_categories_exist_with_unique_ids() {
        let mut ids = std::collections::HashSet::new();
        for c in SIDEBAR_CATEGORIES {
            assert!(ids.insert(c.id), "Duplicate category id: {}", c.id);
        }
        assert!(ids.insert(ABOUT_CATEGORY.id));
        assert_eq!(ids.len(), 17);
        assert_eq!(find_category("security").map(|c| c.id), Some("privacy"));
        assert_eq!(find_category("firewall").map(|c| c.id), Some("privacy"));
        assert_eq!(find_category("password").map(|c| c.id), Some("privacy"));
    }

    #[test]
    fn navigation_history_back_and_forward_works() {
        let mut hist = NavigationHistory::default();
        assert!(!hist.can_go_back());
        assert!(!hist.can_go_forward());
        hist.visit("appearance");
        hist.visit("appearance"); // dedupe consecutive
        assert!(!hist.can_go_back());
        hist.visit("displays");
        hist.visit("network");
        assert!(hist.can_go_back());
        assert!(!hist.can_go_forward());
        assert_eq!(hist.go_back().as_deref(), Some("displays"));
        assert_eq!(hist.current(), Some("displays"));
        assert!(hist.can_go_forward());
        assert_eq!(hist.go_forward().as_deref(), Some("network"));
        assert!(!hist.can_go_forward());
        assert_eq!(hist.go_back().as_deref(), Some("displays"));
        assert_eq!(hist.go_back().as_deref(), Some("appearance"));
        assert!(!hist.can_go_back());
        assert_eq!(hist.go_back(), None);
    }
}
