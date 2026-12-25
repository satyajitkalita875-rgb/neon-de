//! Clean page router for the 16 genuine, working NEON DE Settings categories.

pub mod about;
pub mod appearance;
pub mod applications;
pub mod bluetooth;
pub mod control_center;
pub mod datetime;
pub mod displays;
pub mod dock_panels;
pub mod network;
pub mod power;
pub mod privacy;
pub mod profile;
pub mod shortcuts;
pub mod sound;
pub mod storage;

use std::rc::Rc;

use gtk4::ScrolledWindow;

use crate::state::SettingsController;

/// Builds the GTK4 page widget for any active NEON DE Settings category.
pub fn build_page(category_id: &str, ctrl: Rc<SettingsController>) -> ScrolledWindow {
    match category_id {
        "network" => network::build_page(ctrl),
        "bluetooth" => bluetooth::build_page(ctrl),
        "appearance" => appearance::build_page(ctrl),
        "desktop" => dock_panels::build_desktop_page(ctrl),
        "dock" => dock_panels::build_dock_page(ctrl),
        "control_center" => control_center::build_page(ctrl),
        "effects" => dock_panels::build_effects_page(ctrl),
        "windows" => dock_panels::build_windows_page(ctrl),
        "displays" => displays::build_page(ctrl),
        "sound" => sound::build_page(ctrl),
        "power" => power::build_page(ctrl),
        "storage" => storage::build_page(ctrl),
        "privacy" => privacy::build_page(ctrl),
        "applications" => applications::build_page(ctrl),
        "shortcuts" => shortcuts::build_page(ctrl),
        "datetime" => datetime::build_page(ctrl),
        "about" => about::build_page(ctrl),
        "profile" => profile::build_page(ctrl),
        _ => appearance::build_page(ctrl),
    }
}
