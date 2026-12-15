//! Battery & Power settings: live UPower battery level & health and PowerProfilesDaemon
//! performance profile selector.

use std::rc::Rc;

use gtk4::{
    Align, Box as GtkBox, Button, DropDown, Orientation, ProgressBar, ScrolledWindow, Spinner,
    StringList, prelude::*,
};
use neon_ipc::IpcRequest;
use neon_system::power::{self, PowerStatus};

use crate::{
    state::SettingsController,
    ui::{
        append_rows, boxed_card, info_row, page_shell, run_async, section_heading, setting_row,
        status_badge,
    },
};

const SLEEP_TIMEOUT_PRESETS: &[(u32, &str)] = &[
    (0, "Never"),
    (300, "5 minutes"),
    (600, "10 minutes"),
    (900, "15 minutes"),
    (1800, "30 minutes"),
    (2700, "45 minutes"),
    (3600, "1 hour"),
    (7200, "2 hours"),
];

pub fn build_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();

    let bat_root = GtkBox::new(Orientation::Vertical, 2);
    page.append(&bat_root);

    let load_card = boxed_card();
    let spin = Spinner::new();
    spin.start();
    load_card.append(&setting_row("Checking Power & Battery…", "", &spin));
    bat_root.append(&load_card);

    let sleep_root = GtkBox::new(Orientation::Vertical, 2);
    page.append(&sleep_root);
    render_sleep_timer(&sleep_root, Rc::clone(&ctrl));

    let ctrl_done = Rc::clone(&ctrl);
    let root_done = bat_root.clone();
    run_async(power::query_power_status, move |status| {
        render_power(&root_done, ctrl_done, status);
    });

    scroller
}

fn format_custom_duration(secs: u32) -> String {
    if secs == 0 {
        return "Never".into();
    }
    if secs >= 3600 && secs.is_multiple_of(3600) {
        let hrs = secs / 3600;
        return if hrs == 1 {
            "1 hour".into()
        } else {
            format!("{hrs} hours")
        };
    }
    if secs >= 60 && secs.is_multiple_of(60) {
        let mins = secs / 60;
        return if mins == 1 {
            "1 minute".into()
        } else {
            format!("{mins} minutes")
        };
    }
    if secs == 1 {
        "1 second".into()
    } else {
        format!("{secs} seconds")
    }
}

fn build_sleep_timeout_options(current_secs: u32) -> (Vec<(u32, String)>, u32) {
    let mut opts: Vec<(u32, String)> = SLEEP_TIMEOUT_PRESETS
        .iter()
        .map(|&(secs, lbl)| (secs, lbl.to_string()))
        .collect();
    if let Some(pos) = opts.iter().position(|(secs, _)| *secs == current_secs) {
        return (opts, pos as u32);
    }
    let idx = opts.partition_point(|(secs, _)| *secs < current_secs);
    opts.insert(idx, (current_secs, format_custom_duration(current_secs)));
    (opts, idx as u32)
}

fn render_sleep_timer(root: &GtkBox, ctrl: Rc<SettingsController>) {
    root.append(&section_heading("Sleep Timer"));
    let card = boxed_card();

    let current_secs = ctrl.config.borrow().power.suspend_timeout_seconds;
    let (opts, selected_idx) = build_sleep_timeout_options(current_secs);
    let labels: Vec<&str> = opts.iter().map(|(_, lbl)| lbl.as_str()).collect();
    let dd = DropDown::new(Some(StringList::new(&labels)), gtk4::Expression::NONE);
    dd.set_valign(Align::Center);
    dd.set_selected(selected_idx);

    let ctrl_c = Rc::clone(&ctrl);
    dd.connect_selected_notify(move |combo| {
        let idx = combo.selected() as usize;
        if let Some((secs, lbl)) = opts.get(idx) {
            if ctrl_c.config.borrow().power.suspend_timeout_seconds == *secs {
                return;
            }
            ctrl_c.config.borrow_mut().power.suspend_timeout_seconds = *secs;
            ctrl_c.persist_and_sync(
                Some(IpcRequest::UpdatePower {
                    screen_dim_seconds: None,
                    screen_blank_seconds: None,
                    suspend_timeout_seconds: Some(*secs),
                }),
                &format!("Sleep timer: {lbl}"),
            );
        }
    });

    card.append(&setting_row(
        "Automatic Sleep",
        "Suspend the system automatically after this period of inactivity",
        &dd,
    ));
    root.append(&card);
}

fn render_power(root: &GtkBox, ctrl: Rc<SettingsController>, status: PowerStatus) {
    while let Some(child) = root.first_child() {
        root.remove(&child);
    }

    // ── Battery & Power Mode ─────────────────────────────────────────────────
    root.append(&section_heading("Battery & Performance"));
    let bat_card = boxed_card();

    let mut bat_rows = Vec::new();
    if status.has_battery {
        let pct = status.battery_percentage.clamp(0.0, 100.0);
        let bar = ProgressBar::new();
        bar.set_fraction(pct / 100.0);
        bar.set_width_request(135);
        bar.set_valign(Align::Center);
        bar.set_show_text(true);
        bar.set_text(Some(&format!("{pct:.0}%")));

        bat_rows.push(setting_row(
            "Battery Level",
            status.battery_state.label(),
            &bar,
        ));
        if let Some(health) = status.battery_health_percent {
            bat_rows.push(info_row("Battery Health", "", &format!("{health:.0}%")));
        }
    } else {
        bat_rows.push(setting_row(
            "Power Source",
            "",
            &status_badge("AC Power", "ok"),
        ));
    }

    if !status.available_profiles.is_empty() {
        let seg = GtkBox::new(Orientation::Horizontal, 2);
        seg.add_css_class("settings-seg-track");
        seg.set_valign(Align::Center);

        for prof in &status.available_profiles {
            let label = match prof.as_str() {
                "power-saver" => "Low Power",
                "balanced" => "Balanced",
                "performance" => "Performance",
                other => other,
            };
            let btn = Button::with_label(label);
            btn.add_css_class("settings-seg-btn");
            if status.active_profile.as_deref() == Some(prof.as_str()) {
                btn.add_css_class("active");
            }
            let ctrl_c = Rc::clone(&ctrl);
            let prof_owned = prof.clone();
            let label_owned = label.to_string();
            btn.connect_clicked(move |_| {
                let ctrl_done = Rc::clone(&ctrl_c);
                let p = prof_owned.clone();
                let lbl = label_owned.clone();
                run_async(
                    move || power::set_power_profile(&p),
                    move |res| match res {
                        Ok(()) => {
                            ctrl_done.set_status_ok(&format!("Power mode: {lbl}"));
                            ctrl_done.rebuild_page("power");
                        }
                        Err(e) => ctrl_done.set_status_err(&format!("Power mode failed: {e}")),
                    },
                );
            });
            seg.append(&btn);
        }

        bat_rows.push(setting_row("Power Mode", "", &seg));
    }

    append_rows(&bat_card, bat_rows);
    root.append(&bat_card);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_timeout_presets_include_default_and_never() {
        let (opts, idx) = build_sleep_timeout_options(1800);
        assert_eq!(opts.first(), Some(&(0, "Never".to_string())));
        assert_eq!(opts.get(idx as usize), Some(&(1800, "30 minutes".to_string())));
    }

    #[test]
    fn sleep_timeout_options_preserve_custom_duration_in_sorted_order() {
        let (opts, idx) = build_sleep_timeout_options(420);
        assert_eq!(opts.get(idx as usize), Some(&(420, "7 minutes".to_string())));
        assert!(opts.windows(2).all(|w| w[0].0 < w[1].0));

        let (sec_opts, sec_idx) = build_sleep_timeout_options(45);
        assert_eq!(
            sec_opts.get(sec_idx as usize),
            Some(&(45, "45 seconds".to_string()))
        );
    }
}
