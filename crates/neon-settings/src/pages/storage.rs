//! Storage & Printers settings: mounted disks with safe USB ejection (`udisksctl`),
//! CUPS printer overview, and a full Windows-style **Printing Preferences** subpage
//! (Paper Type, Photo Glossy/Matte/Luster, Paper Size, Borderless, Quality, Color Mode,
//! Scaling, Orientation, Pages per Sheet, Presets, Test Page, Print File, and Queue).

use std::{cell::RefCell, rc::Rc};

use gtk4::{
    Align, Box as GtkBox, Button, DropDown, FileFilter, Image, Label, Orientation, PolicyType,
    ProgressBar, ScrolledWindow, Spinner, Stack, StackTransitionType, StringList, Switch, gio,
    glib, pango, prelude::*,
};
use neon_system::storage::{
    self, PrinterInfo, PrinterOption, PrinterPreferences, StorageAndDevicesSnapshot,
};

use crate::{
    state::SettingsController,
    ui::{
        append_rows, boxed_card, clamp_dropdown, confirm_action_dialog, row_separator, run_async,
        section_heading, setting_row, status_badge,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrintPreset {
    Document,
    PhotoGlossy,
    PhotoMatte,
    DraftMono,
}

#[derive(Clone)]
struct StorageView {
    ctrl: Rc<SettingsController>,
    scroller: ScrolledWindow,
    stack: Stack,
    overview_box: GtkBox,
    detail_box: GtkBox,
    active_printer: Rc<RefCell<Option<String>>>,
    snapshot: Rc<RefCell<Option<StorageAndDevicesSnapshot>>>,
    prefs: Rc<RefCell<Option<PrinterPreferences>>>,
}

pub fn build_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let stack = Stack::new();
    stack.set_transition_type(StackTransitionType::SlideLeftRight);
    stack.set_transition_duration(180);
    stack.set_hhomogeneous(true);
    stack.set_vhomogeneous(false);
    stack.set_hexpand(true);

    let overview_box = GtkBox::new(Orientation::Vertical, 2);
    overview_box.add_css_class("settings-content-clamp");
    overview_box.set_hexpand(true);

    let detail_box = GtkBox::new(Orientation::Vertical, 2);
    detail_box.add_css_class("settings-content-clamp");
    detail_box.set_hexpand(true);

    stack.add_named(&overview_box, Some("overview"));
    stack.add_named(&detail_box, Some("detail"));
    stack.set_visible_child_name("overview");

    let scroller = ScrolledWindow::builder()
        .hscrollbar_policy(PolicyType::External)
        .vscrollbar_policy(PolicyType::Automatic)
        .propagate_natural_width(false)
        .hexpand(true)
        .vexpand(true)
        .child(&stack)
        .build();

    let view = StorageView {
        ctrl: Rc::clone(&ctrl),
        scroller: scroller.clone(),
        stack,
        overview_box,
        detail_box,
        active_printer: Rc::new(RefCell::new(None)),
        snapshot: Rc::new(RefCell::new(None)),
        prefs: Rc::new(RefCell::new(None)),
    };

    {
        let v = view.clone();
        ctrl.register_subpage_back(
            "storage",
            Rc::new(move || {
                if v.active_printer.borrow().is_some() {
                    v.go_overview();
                    true
                } else {
                    false
                }
            }),
        );
    }

    view.render_loading(&view.overview_box, "Scanning Storage & Printers…");
    view.refresh_overview();
    scroller
}

impl StorageView {
    fn refresh_overview(&self) {
        let v = self.clone();
        run_async(storage::query_storage_and_devices, move |snap| {
            *v.snapshot.borrow_mut() = Some(snap);
            if v.active_printer.borrow().is_none() {
                v.render_overview();
            }
        });
    }

    fn open_printer(&self, printer: &PrinterInfo) {
        *self.active_printer.borrow_mut() = Some(printer.name.clone());
        *self.prefs.borrow_mut() = None;
        self.render_loading(&self.detail_box, "Loading Printing Preferences…");
        self.stack.set_visible_child_name("detail");
        self.scroller.vadjustment().set_value(0.0);
        self.ctrl.notify_subpage_header(Some(&printer.display_name));

        let win = self.ctrl.window.clone();
        glib::idle_add_local_once(move || {
            gtk4::prelude::GtkWindowExt::set_focus(&win, gtk4::Widget::NONE);
        });

        self.refresh_printer_prefs(&printer.name, false);
    }

    fn go_overview(&self) {
        *self.active_printer.borrow_mut() = None;
        *self.prefs.borrow_mut() = None;
        self.render_overview();
        self.stack.set_visible_child_name("overview");
        self.scroller.vadjustment().set_value(0.0);
        self.ctrl.notify_subpage_header(None);
        self.refresh_overview();
    }

    fn refresh_printer_prefs(&self, printer_name: &str, preserve_scroll: bool) {
        let name = printer_name.to_string();
        let v = self.clone();
        run_async(
            move || storage::query_printer_preferences(&name),
            move |res| {
                if v.active_printer.borrow().as_deref() != Some(printer_name_matches(&res))
                    && res.is_ok()
                {
                    return;
                }
                match res {
                    Ok(p) => {
                        *v.prefs.borrow_mut() = Some(p);
                        v.render_printer_prefs(preserve_scroll);
                    }
                    Err(e) => {
                        v.render_prefs_error(&e);
                    }
                }
            },
        );
    }

    fn refresh_active_printer(&self, preserve_scroll: bool) {
        let Some(name) = self.active_printer.borrow().clone() else {
            return;
        };
        let v = self.clone();
        run_async(
            move || storage::query_printer_preferences(&name),
            move |res| match res {
                Ok(p) => {
                    if v.active_printer.borrow().as_deref() == Some(p.printer_name.as_str()) {
                        *v.prefs.borrow_mut() = Some(p);
                        v.render_printer_prefs(preserve_scroll);
                    }
                }
                Err(e) => {
                    v.ctrl.set_status_err(&e);
                }
            },
        );
    }

    fn apply_options_async(&self, options: Vec<(String, String)>, toast_ok: String) {
        let Some(printer) = self.active_printer.borrow().clone() else {
            return;
        };
        let v = self.clone();
        run_async(
            move || {
                let refs: Vec<(&str, &str)> = options
                    .iter()
                    .map(|(k, val)| (k.as_str(), val.as_str()))
                    .collect();
                storage::apply_printer_options(&printer, &refs)
            },
            move |res| {
                match res {
                    Ok(()) => v.ctrl.set_status_ok(&toast_ok),
                    Err(e) => v.ctrl.set_status_err(&e),
                }
                v.refresh_active_printer(true);
            },
        );
    }

    fn render_loading(&self, container: &GtkBox, message: &str) {
        clear_children(container);
        let card = boxed_card();
        let spin = Spinner::new();
        spin.start();
        card.append(&setting_row(message, "", &spin));
        container.append(&card);
    }

    fn render_prefs_error(&self, message: &str) {
        clear_children(&self.detail_box);
        let card = boxed_card();
        let retry = Button::with_label("Retry");
        retry.add_css_class("settings-secondary-btn");
        let v = self.clone();
        retry.connect_clicked(move |_| {
            if let Some(name) = v.active_printer.borrow().clone() {
                v.render_loading(&v.detail_box, "Loading Printing Preferences…");
                v.refresh_active_printer(false);
                let _ = name;
            }
        });
        card.append(&setting_row("Could Not Load Printer Options", message, &retry));
        self.detail_box.append(&card);
    }

    // =========================================================================
    // OVERVIEW PAGE (Disks & Volumes + Clickable Printers)
    // =========================================================================

    fn render_overview(&self) {
        clear_children(&self.overview_box);
        let Some(snap) = self.snapshot.borrow().clone() else {
            self.render_loading(&self.overview_box, "Scanning Storage & Printers…");
            return;
        };

        // ── Mounted Disks & Volumes ──────────────────────────────────────────
        let hdr_row = GtkBox::new(Orientation::Horizontal, 8);
        let sec = section_heading(&format!("Disks & Volumes ({})", snap.devices.len()));
        sec.set_hexpand(true);
        let refresh_btn = Button::with_label("Refresh");
        refresh_btn.add_css_class("settings-secondary-btn");
        refresh_btn.set_valign(Align::Center);
        {
            let v = self.clone();
            refresh_btn.connect_clicked(move |_| v.refresh_overview());
        }
        hdr_row.append(&sec);
        hdr_row.append(&refresh_btn);
        self.overview_box.append(&hdr_row);

        let disk_card = boxed_card();
        if snap.devices.is_empty() {
            disk_card.append(&value_row("No Mounted Volumes", "", "—"));
        } else {
            let mut rows = Vec::new();
            for dev in &snap.devices {
                let right = GtkBox::new(Orientation::Horizontal, 8);
                right.set_valign(Align::Center);

                if dev.mountpoint.is_some() {
                    let bar = ProgressBar::new();
                    bar.set_fraction(f64::from(dev.used_percent) / 100.0);
                    bar.set_width_request(100);
                    bar.set_show_text(true);
                    bar.set_text(Some(&format!("{}%", dev.used_percent)));
                    right.append(&bar);
                } else {
                    right.append(&status_badge("Unmounted", ""));
                }

                if dev.removable && snap.udisks_available {
                    let eject_btn = Button::with_label("Eject");
                    eject_btn.add_css_class("settings-secondary-btn");
                    let v = self.clone();
                    let dev_path = dev.device.clone();
                    eject_btn.connect_clicked(move |_| {
                        let v_done = v.clone();
                        let p = dev_path.clone();
                        v.ctrl.set_status_info(&format!("Ejecting {p}…"));
                        run_async(
                            move || storage::eject_removable_device(&p),
                            move |res| match res {
                                Ok(()) => {
                                    v_done.ctrl.set_status_ok("Safely ejected drive");
                                    v_done.refresh_overview();
                                }
                                Err(e) => v_done.ctrl.set_status_err(&e),
                            },
                        );
                    });
                    right.append(&eject_btn);
                }

                let title = dev.mountpoint.as_deref().unwrap_or(dev.device.as_str());
                let sub = if dev.mountpoint.is_some() {
                    format!("{} / {}, {}", dev.used_human, dev.size_human, dev.fstype)
                } else {
                    format!("{}, {}", dev.size_human, dev.fstype)
                };
                let row = setting_row(title, &sub, &right);
                row.set_tooltip_text(Some(&dev.device));
                rows.push(row);
            }
            append_rows(&disk_card, rows);
        }
        self.overview_box.append(&disk_card);

        // ── Printers ─────────────────────────────────────────────────────────
        if snap.cups_available {
            self.overview_box.append(&section_heading("Printers"));
            let pr_card = boxed_card();
            if snap.printers.is_empty() {
                pr_card.append(&empty_card_hint("No printers configured."));
            } else {
                let mut rows = Vec::new();
                for pr in &snap.printers {
                    rows.push(self.make_printer_row(pr));
                }
                append_widget_rows(&pr_card, rows);
            }
            self.overview_box.append(&pr_card);

            if !snap.printers.is_empty() {
                self.overview_box.append(&footer_caption(
                    "Select a printer to configure paper type, photo quality, borderless printing, and print queue.",
                ));
            }
        }
    }

    fn make_printer_row(&self, pr: &PrinterInfo) -> Button {
        let btn = Button::new();
        btn.add_css_class("privacy-nav-row");
        btn.set_hexpand(true);

        let row = GtkBox::new(Orientation::Horizontal, 10);
        row.set_valign(Align::Center);
        row.set_hexpand(true);

        let icon = Image::from_icon_name("printer-symbolic");
        icon.set_pixel_size(16);
        icon.add_css_class("privacy-nav-icon");
        icon.set_size_request(20, 20);
        icon.set_valign(Align::Center);
        row.append(&icon);

        let text = GtkBox::new(Orientation::Vertical, 1);
        text.set_hexpand(true);
        text.set_valign(Align::Center);
        let title = Label::new(Some(&pr.display_name));
        title.add_css_class("settings-row-title");
        title.set_halign(Align::Start);
        title.set_ellipsize(pango::EllipsizeMode::End);
        text.append(&title);

        let mut sub_parts = vec![pr.status.clone()];
        if pr.active_jobs > 0 {
            sub_parts.push(if pr.active_jobs == 1 {
                "1 job".into()
            } else {
                format!("{} jobs", pr.active_jobs)
            });
        }
        let sub = Label::new(Some(&sub_parts.join(", ")));
        sub.add_css_class("settings-row-desc");
        sub.set_halign(Align::Start);
        text.append(&sub);
        row.append(&text);

        if pr.is_default {
            row.append(&status_indicator(Some("ok"), "Default"));
        } else {
            let lbl = Label::new(Some("Preferences"));
            lbl.add_css_class("privacy-row-meta");
            lbl.set_valign(Align::Center);
            row.append(&lbl);
        }

        let chev = Image::from_icon_name("go-next-symbolic");
        chev.set_pixel_size(13);
        chev.add_css_class("privacy-chevron");
        row.append(&chev);

        btn.set_child(Some(&row));
        if let Some(ref model) = pr.make_model {
            btn.set_tooltip_text(Some(model));
        }

        let v = self.clone();
        let pr_c = pr.clone();
        btn.connect_clicked(move |_| v.open_printer(&pr_c));
        btn
    }

    // =========================================================================
    // PRINTING PREFERENCES SUBPAGE (Windows-style driver defaults in macOS UI)
    // =========================================================================

    fn render_printer_prefs(&self, preserve_scroll: bool) {
        let prev_scroll = if preserve_scroll {
            Some(self.scroller.vadjustment().value())
        } else {
            None
        };

        clear_children(&self.detail_box);
        let Some(prefs) = self.prefs.borrow().clone() else {
            self.render_loading(&self.detail_box, "Loading Printing Preferences…");
            return;
        };

        // ── Quick Presets Segmented Bar ──────────────────────────────────────
        let presets = available_presets(&prefs);
        if !presets.is_empty() {
            let active_preset = detect_active_preset(&prefs);
            let seg = GtkBox::new(Orientation::Horizontal, 2);
            seg.add_css_class("settings-seg-track");
            seg.set_homogeneous(true);
            seg.set_margin_bottom(6);

            for (preset, label, opts, toast) in presets {
                let btn = Button::with_label(label);
                btn.add_css_class("settings-seg-btn");
                if active_preset == Some(preset) {
                    btn.add_css_class("active");
                }
                let v = self.clone();
                btn.connect_clicked(move |_| {
                    v.apply_options_async(opts.clone(), toast.clone());
                });
                seg.append(&btn);
            }
            self.detail_box.append(&seg);
        }

        // ── Card 1: Paper & Media ────────────────────────────────────────────
        self.detail_box.append(&section_heading("Paper & Media"));
        let paper_card = boxed_card();
        let mut paper_rows = Vec::new();

        if let Some(ref mt) = prefs.media_type {
            paper_rows.push(self.make_option_dropdown_row(mt, 24));
        }

        if !prefs.paper_sizes.is_empty() {
            let labels: Vec<&str> = prefs.paper_sizes.iter().map(|s| s.label.as_str()).collect();
            let cur_idx = prefs
                .current_paper_size
                .as_deref()
                .and_then(|cur| prefs.paper_sizes.iter().position(|s| s.base_value == cur))
                .unwrap_or(0);
            let dd = DropDown::new(Some(StringList::new(&labels)), gtk4::Expression::NONE);
            dd.set_valign(Align::Center);
            clamp_dropdown(&dd, 20);
            dd.set_selected(cur_idx as u32);
            {
                let v = self.clone();
                let sizes = prefs.paper_sizes.clone();
                let cur_bl = prefs.borderless;
                dd.connect_selected_notify(move |combo| {
                    let idx = combo.selected() as usize;
                    if idx == cur_idx {
                        return;
                    }
                    if let Some(chosen) = sizes.get(idx) {
                        combo.set_sensitive(false);
                        let value = if cur_bl && chosen.supports_borderless {
                            format!("{}.Borderless", chosen.base_value)
                        } else {
                            chosen.base_value.clone()
                        };
                        v.apply_options_async(
                            vec![("PageSize".into(), value)],
                            format!("Paper Size: {}", chosen.label),
                        );
                    }
                });
            }
            paper_rows.push(setting_row("Paper Size", "", &dd));

            // Borderless switch paired cleanly with the active paper size
            let active_size = prefs
                .paper_sizes
                .get(cur_idx)
                .cloned();
            if let Some(sz) = active_size {
                let sw = Switch::new();
                sw.set_active(prefs.borderless && sz.supports_borderless);
                sw.set_sensitive(sz.supports_borderless);
                sw.set_valign(Align::Center);
                let v = self.clone();
                let base_sz = sz.base_value.clone();
                sw.connect_state_set(move |switch_w, enabled| {
                    switch_w.set_sensitive(false);
                    let val = if enabled {
                        format!("{base_sz}.Borderless")
                    } else {
                        base_sz.clone()
                    };
                    let msg = if enabled {
                        "Borderless printing enabled"
                    } else {
                        "Borderless printing disabled"
                    };
                    v.apply_options_async(vec![("PageSize".into(), val)], msg.into());
                    glib::Propagation::Stop
                });
                let sub = if sz.supports_borderless {
                    "Prints edge-to-edge without margins"
                } else {
                    "Not available for this paper size"
                };
                paper_rows.push(setting_row("Borderless Printing", sub, &sw));
            }
        }

        if let Some(ref slot) = prefs.input_slot
            && slot.choices.len() > 1
        {
            paper_rows.push(self.make_option_dropdown_row(slot, 18));
        }

        if paper_rows.is_empty() {
            paper_card.append(&empty_card_hint("No paper options reported by this printer."));
        } else {
            append_rows(&paper_card, paper_rows);
        }
        self.detail_box.append(&paper_card);

        // ── Card 2: Quality & Layout ─────────────────────────────────────────
        self.detail_box.append(&section_heading("Quality & Layout"));
        let qual_card = boxed_card();
        let mut qual_rows = Vec::new();

        if let Some(ref q) = prefs.print_quality {
            qual_rows.push(self.make_option_dropdown_row(q, 18));
        }
        if let Some(ref cm) = prefs.color_model {
            qual_rows.push(self.make_option_dropdown_row(cm, 18));
        }
        if let Some(ref dup) = prefs.duplex
            && dup.choices.len() > 1
        {
            qual_rows.push(self.make_option_dropdown_row(dup, 22));
        }
        if let Some(ref sc) = prefs.print_scaling {
            qual_rows.push(self.make_option_dropdown_row(sc, 20));
        }

        // Orientation (Portrait / Landscape)
        {
            let orient_items = ["Portrait", "Landscape"];
            let cur_idx = if prefs.orientation == "4" { 1u32 } else { 0u32 };
            let dd = DropDown::new(Some(StringList::new(&orient_items)), gtk4::Expression::NONE);
            dd.set_valign(Align::Center);
            clamp_dropdown(&dd, 14);
            dd.set_selected(cur_idx);
            let v = self.clone();
            dd.connect_selected_notify(move |combo| {
                let idx = combo.selected();
                if idx == cur_idx {
                    return;
                }
                combo.set_sensitive(false);
                let (val, lbl) = if idx == 1 {
                    ("4", "Landscape")
                } else {
                    ("3", "Portrait")
                };
                v.apply_options_async(
                    vec![("orientation-requested".into(), val.into())],
                    format!("Orientation: {lbl}"),
                );
            });
            qual_rows.push(setting_row("Orientation", "", &dd));
        }

        // Pages per Sheet (N-up)
        {
            let nup_vals = [1u32, 2, 4, 6, 9];
            let nup_labels = ["1", "2", "4", "6", "9"];
            let cur_idx = nup_vals
                .iter()
                .position(|&n| n == prefs.number_up)
                .unwrap_or(0) as u32;
            let dd = DropDown::new(Some(StringList::new(&nup_labels)), gtk4::Expression::NONE);
            dd.set_valign(Align::Center);
            clamp_dropdown(&dd, 8);
            dd.set_selected(cur_idx);
            let v = self.clone();
            dd.connect_selected_notify(move |combo| {
                let idx = combo.selected() as usize;
                if idx as u32 == cur_idx {
                    return;
                }
                if let Some(&n) = nup_vals.get(idx) {
                    combo.set_sensitive(false);
                    v.apply_options_async(
                        vec![("number-up".into(), n.to_string())],
                        format!("Pages per Sheet: {n}"),
                    );
                }
            });
            qual_rows.push(setting_row("Pages per Sheet", "", &dd));
        }

        if let Some(ref ri) = prefs.rendering_intent
            && ri.choices.len() > 1
        {
            qual_rows.push(self.make_option_dropdown_row(ri, 18));
        }

        append_rows(&qual_card, qual_rows);
        self.detail_box.append(&qual_card);

        // ── Optional Card: Additional Driver Options ─────────────────────────
        if !prefs.extra_options.is_empty() {
            self.detail_box
                .append(&section_heading("Additional Options"));
            let extra_card = boxed_card();
            let extra_rows: Vec<GtkBox> = prefs
                .extra_options
                .iter()
                .map(|opt| self.make_option_dropdown_row(opt, 20))
                .collect();
            append_rows(&extra_card, extra_rows);
            self.detail_box.append(&extra_card);
        }

        // ── Card 3: Print & Queue ────────────────────────────────────────────
        self.detail_box.append(&section_heading("Print & Queue"));
        let queue_card = boxed_card();
        let mut q_rows = Vec::new();

        if prefs.is_default {
            q_rows.push(setting_row(
                "Default Printer",
                "",
                &status_indicator(Some("ok"), "Default"),
            ));
        } else {
            let def_btn = Button::with_label("Set as Default");
            def_btn.add_css_class("settings-secondary-btn");
            let v = self.clone();
            let pname = prefs.printer_name.clone();
            let dname = prefs.display_name.clone();
            def_btn.connect_clicked(move |b| {
                b.set_sensitive(false);
                let v_done = v.clone();
                let name_run = pname.clone();
                let disp = dname.clone();
                run_async(
                    move || storage::set_default_printer(&name_run),
                    move |res| {
                        match res {
                            Ok(()) => v_done
                                .ctrl
                                .set_status_ok(&format!("{disp} set as default printer")),
                            Err(e) => v_done.ctrl.set_status_err(&e),
                        }
                        v_done.refresh_active_printer(true);
                    },
                );
            });
            q_rows.push(setting_row("Default Printer", "Not selected", &def_btn));
        }

        // Quick Print row (Print File… + Test Page)
        let actions_box = GtkBox::new(Orientation::Horizontal, 6);
        actions_box.set_valign(Align::Center);

        let print_file_btn = Button::with_label("Print File…");
        print_file_btn.add_css_class("settings-action-btn");
        {
            let v = self.clone();
            let prefs_snap = prefs.clone();
            print_file_btn.connect_clicked(move |_| {
                v.open_print_file_dialog(&prefs_snap);
            });
        }

        let test_btn = Button::with_label("Test Page");
        test_btn.add_css_class("settings-secondary-btn");
        {
            let v = self.clone();
            let pname = prefs.printer_name.clone();
            test_btn.connect_clicked(move |b| {
                b.set_sensitive(false);
                let v_done = v.clone();
                let b_done = b.clone();
                let name_run = pname.clone();
                run_async(
                    move || storage::print_test_page(&name_run),
                    move |res| {
                        b_done.set_sensitive(true);
                        match res {
                            Ok(msg) => v_done.ctrl.set_status_ok(&msg),
                            Err(e) => v_done.ctrl.set_status_err(&e),
                        }
                        v_done.refresh_active_printer(true);
                    },
                );
            });
        }

        actions_box.append(&print_file_btn);
        actions_box.append(&test_btn);
        q_rows.push(setting_row(
            "Quick Print",
            "Print a photo or PDF using the settings above",
            &actions_box,
        ));

        if prefs.jobs.is_empty() {
            q_rows.push(value_row("Print Queue", "", "No active jobs"));
        } else {
            for job in &prefs.jobs {
                let cancel_btn = Button::with_label("Cancel");
                cancel_btn.add_css_class("settings-destructive-btn");
                let v = self.clone();
                let jid = job.id.clone();
                cancel_btn.connect_clicked(move |b| {
                    b.set_sensitive(false);
                    let v_done = v.clone();
                    let id_run = jid.clone();
                    run_async(
                        move || storage::cancel_print_job(&id_run),
                        move |res| {
                            match res {
                                Ok(()) => v_done.ctrl.set_status_ok("Canceled print job"),
                                Err(e) => v_done.ctrl.set_status_err(&e),
                            }
                            v_done.refresh_active_printer(true);
                        },
                    );
                });
                let sub = match job.size_bytes {
                    Some(b) => format!("{}, {}", job.state, storage::format_bytes_human(b)),
                    None => job.state.clone(),
                };
                q_rows.push(setting_row(&job.title, &sub, &cancel_btn));
            }
        }

        append_rows(&queue_card, q_rows);
        self.detail_box.append(&queue_card);

        if prefs.jobs.len() >= 2 {
            let q_foot = GtkBox::new(Orientation::Horizontal, 8);
            q_foot.set_halign(Align::End);
            let clear_btn = Button::with_label("Cancel All Jobs…");
            clear_btn.add_css_class("settings-destructive-btn");
            let v = self.clone();
            let pname = prefs.printer_name.clone();
            clear_btn.connect_clicked(move |_| {
                let v_c = v.clone();
                let p_c = pname.clone();
                confirm_action_dialog(
                    &v.ctrl.window,
                    "Cancel All Print Jobs?",
                    "Removes all pending jobs from this printer's queue.",
                    "Cancel All",
                    true,
                    move || {
                        let v_done = v_c.clone();
                        let name_run = p_c.clone();
                        run_async(
                            move || storage::cancel_all_print_jobs(&name_run),
                            move |res| {
                                match res {
                                    Ok(()) => v_done.ctrl.set_status_ok("Cleared print queue"),
                                    Err(e) => v_done.ctrl.set_status_err(&e),
                                }
                                v_done.refresh_active_printer(true);
                            },
                        );
                    },
                );
            });
            q_foot.append(&clear_btn);
            self.detail_box.append(&q_foot);
        }

        // ── Bottom Footer Caption + Reset Defaults ───────────────────────────
        let footer = GtkBox::new(Orientation::Horizontal, 10);
        footer.add_css_class("privacy-overview-footer");
        footer.set_valign(Align::Center);

        let caption = Label::new(Some(
            "Saved preferences apply automatically in apps and print dialogs.",
        ));
        caption.add_css_class("privacy-overview-caption");
        caption.set_halign(Align::Start);
        caption.set_xalign(0.0);
        caption.set_hexpand(true);
        caption.set_wrap(true);
        footer.append(&caption);

        let reset_btn = Button::with_label("Reset Defaults…");
        reset_btn.add_css_class("settings-secondary-btn");
        {
            let v = self.clone();
            let prefs_c = prefs.clone();
            reset_btn.connect_clicked(move |_| {
                let v_c = v.clone();
                let p_c = prefs_c.clone();
                confirm_action_dialog(
                    &v.ctrl.window,
                    "Reset Printing Preferences?",
                    "Restores standard Plain Paper, A4/Letter, Normal quality, and Color defaults for this printer.",
                    "Reset Defaults",
                    true,
                    move || {
                        let v_done = v_c.clone();
                        let name = p_c.printer_name.clone();
                        run_async(
                            move || storage::reset_printer_preferences(&name, &p_c),
                            move |res| {
                                match res {
                                    Ok(()) => {
                                        v_done.ctrl.set_status_ok("Reset printer defaults")
                                    }
                                    Err(e) => v_done.ctrl.set_status_err(&e),
                                }
                                v_done.refresh_active_printer(true);
                            },
                        );
                    },
                );
            });
        }
        footer.append(&reset_btn);
        self.detail_box.append(&footer);

        if let Some(pos) = prev_scroll {
            let adj = self.scroller.vadjustment();
            glib::idle_add_local_once(move || {
                adj.set_value(pos);
            });
        }
    }

    fn make_option_dropdown_row(&self, opt: &PrinterOption, max_chars: i32) -> GtkBox {
        let labels: Vec<&str> = opt.choices.iter().map(|c| c.label.as_str()).collect();
        let cur_idx = opt
            .choices
            .iter()
            .position(|c| c.value == opt.current)
            .unwrap_or(0);
        let dd = DropDown::new(Some(StringList::new(&labels)), gtk4::Expression::NONE);
        dd.set_valign(Align::Center);
        clamp_dropdown(&dd, max_chars);
        dd.set_selected(cur_idx as u32);

        let v = self.clone();
        let key = opt.key.clone();
        let opt_label = opt.label.clone();
        let choices = opt.choices.clone();
        dd.connect_selected_notify(move |combo| {
            let idx = combo.selected() as usize;
            if idx == cur_idx {
                return;
            }
            if let Some(chosen) = choices.get(idx) {
                combo.set_sensitive(false);
                v.apply_options_async(
                    vec![(key.clone(), chosen.value.clone())],
                    format!("{opt_label}: {}", chosen.label),
                );
            }
        });
        setting_row(&opt.label, "", &dd)
    }

    fn open_print_file_dialog(&self, prefs: &PrinterPreferences) {
        let filter = FileFilter::new();
        filter.set_name(Some("Images & PDF Documents"));
        filter.add_mime_type("application/pdf");
        filter.add_mime_type("image/png");
        filter.add_mime_type("image/jpeg");
        filter.add_mime_type("image/webp");
        filter.add_pattern("*.pdf");
        filter.add_pattern("*.png");
        filter.add_pattern("*.jpg");
        filter.add_pattern("*.jpeg");
        filter.add_pattern("*.webp");

        let filters = gio::ListStore::new::<FileFilter>();
        filters.append(&filter);

        let dialog = gtk4::FileDialog::builder()
            .title("Print Photo or Document")
            .modal(true)
            .filters(&filters)
            .build();

        let v = self.clone();
        let pname = prefs.printer_name.clone();
        let opts = current_lp_options(prefs);
        dialog.open(Some(&self.ctrl.window), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res
                && let Some(path) = file.path()
            {
                let v_done = v.clone();
                let name_run = pname.clone();
                let opts_run = opts.clone();
                run_async(
                    move || {
                        let refs: Vec<(&str, &str)> = opts_run
                            .iter()
                            .map(|(k, val)| (k.as_str(), val.as_str()))
                            .collect();
                        storage::print_file_with_options(&name_run, &path, &refs)
                    },
                    move |r| {
                        match r {
                            Ok(msg) => v_done.ctrl.set_status_ok(&msg),
                            Err(e) => v_done.ctrl.set_status_err(&e),
                        }
                        v_done.refresh_active_printer(true);
                    },
                );
            }
        });
    }
}

// ============================================================================
// Preset Helpers & Shared Local UI Helpers
// ============================================================================

fn printer_name_matches(res: &Result<PrinterPreferences, String>) -> &str {
    match res {
        Ok(p) => p.printer_name.as_str(),
        Err(_) => "",
    }
}

fn find_glossy_media(mt: &PrinterOption) -> Option<&str> {
    let priority = [
        "Com.canonMtglossy",
        "Com.canonMtgr",
        "photographic-glossy",
        "PhotographicGlossy",
        "photographic-high-gloss",
        "PhotographicHighGloss",
        "Com.canonMtsemisuper",
        "photographic-semi-gloss",
        "Photographic",
    ];
    for key in priority {
        if let Some(c) = mt
            .choices
            .iter()
            .find(|c| c.value.eq_ignore_ascii_case(key))
        {
            return Some(c.value.as_str());
        }
    }
    None
}

fn find_matte_media(mt: &PrinterOption) -> Option<&str> {
    let priority = ["Com.canonMtmat", "photographic-matte", "PhotographicMatte"];
    for key in priority {
        if let Some(c) = mt
            .choices
            .iter()
            .find(|c| c.value.eq_ignore_ascii_case(key))
        {
            return Some(c.value.as_str());
        }
    }
    None
}

fn find_plain_media(mt: &PrinterOption) -> Option<&str> {
    mt.choices
        .iter()
        .find(|c| c.value.eq_ignore_ascii_case("Stationery"))
        .map(|c| c.value.as_str())
}

fn available_presets(
    prefs: &PrinterPreferences,
) -> Vec<(PrintPreset, &'static str, Vec<(String, String)>, String)> {
    let Some(ref mt) = prefs.media_type else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let cur_size = prefs.current_paper_size.as_deref();
    let cur_supports_bl = cur_size.is_some_and(|cs| {
        prefs
            .paper_sizes
            .iter()
            .any(|s| s.base_value == cs && s.supports_borderless)
    });

    if let Some(plain) = find_plain_media(mt) {
        let mut opts = vec![("MediaType".into(), plain.into())];
        if let Some(ref q) = prefs.print_quality
            && q.choices.iter().any(|c| c.value == "Normal")
        {
            opts.push((q.key.clone(), "Normal".into()));
        }
        if let Some(ref cm) = prefs.color_model
            && cm.choices.iter().any(|c| c.value == "RGB")
        {
            opts.push(("ColorModel".into(), "RGB".into()));
        }
        if let Some(cs) = cur_size {
            opts.push(("PageSize".into(), cs.into()));
        }
        out.push((
            PrintPreset::Document,
            "Document",
            opts,
            "Preset applied: Document (Plain Paper)".into(),
        ));
    }

    if let Some(glossy) = find_glossy_media(mt) {
        let mut opts = vec![("MediaType".into(), glossy.into())];
        if let Some(ref q) = prefs.print_quality
            && q.choices.iter().any(|c| c.value == "High")
        {
            opts.push((q.key.clone(), "High".into()));
        }
        if let Some(ref cm) = prefs.color_model
            && cm.choices.iter().any(|c| c.value == "RGB")
        {
            opts.push(("ColorModel".into(), "RGB".into()));
        }
        if let Some(cs) = cur_size {
            let sz = if cur_supports_bl {
                format!("{cs}.Borderless")
            } else {
                cs.into()
            };
            opts.push(("PageSize".into(), sz));
        }
        out.push((
            PrintPreset::PhotoGlossy,
            "Photo Glossy",
            opts,
            "Preset applied: Photo Glossy (High Quality)".into(),
        ));
    }

    if let Some(matte) = find_matte_media(mt) {
        let mut opts = vec![("MediaType".into(), matte.into())];
        if let Some(ref q) = prefs.print_quality
            && q.choices.iter().any(|c| c.value == "High")
        {
            opts.push((q.key.clone(), "High".into()));
        }
        if let Some(ref cm) = prefs.color_model
            && cm.choices.iter().any(|c| c.value == "RGB")
        {
            opts.push(("ColorModel".into(), "RGB".into()));
        }
        if let Some(cs) = cur_size {
            let sz = if cur_supports_bl {
                format!("{cs}.Borderless")
            } else {
                cs.into()
            };
            opts.push(("PageSize".into(), sz));
        }
        out.push((
            PrintPreset::PhotoMatte,
            "Photo Matte",
            opts,
            "Preset applied: Photo Matte (High Quality)".into(),
        ));
    }

    if let Some(plain) = find_plain_media(mt) {
        let mut opts = vec![("MediaType".into(), plain.into())];
        if let Some(ref q) = prefs.print_quality
            && q.choices.iter().any(|c| c.value == "Draft")
        {
            opts.push((q.key.clone(), "Draft".into()));
        }
        if let Some(ref cm) = prefs.color_model
            && cm.choices.iter().any(|c| c.value == "Gray")
        {
            opts.push(("ColorModel".into(), "Gray".into()));
        }
        if let Some(cs) = cur_size {
            opts.push(("PageSize".into(), cs.into()));
        }
        out.push((
            PrintPreset::DraftMono,
            "Draft B&W",
            opts,
            "Preset applied: Draft B&W".into(),
        ));
    }

    out
}

fn detect_active_preset(prefs: &PrinterPreferences) -> Option<PrintPreset> {
    let mt = prefs.media_type.as_ref()?;
    let q = prefs.print_quality.as_ref().map(|x| x.current.as_str());
    let cm = prefs.color_model.as_ref().map(|x| x.current.as_str());
    if find_plain_media(mt) == Some(mt.current.as_str())
        && q == Some("Normal")
        && cm == Some("RGB")
        && !prefs.borderless
    {
        return Some(PrintPreset::Document);
    }
    if find_glossy_media(mt) == Some(mt.current.as_str()) && q == Some("High") && cm == Some("RGB")
    {
        return Some(PrintPreset::PhotoGlossy);
    }
    if find_matte_media(mt) == Some(mt.current.as_str()) && q == Some("High") && cm == Some("RGB")
    {
        return Some(PrintPreset::PhotoMatte);
    }
    if find_plain_media(mt) == Some(mt.current.as_str())
        && q == Some("Draft")
        && cm == Some("Gray")
    {
        return Some(PrintPreset::DraftMono);
    }
    None
}

fn current_lp_options(prefs: &PrinterPreferences) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(ref sz) = prefs.current_paper_size {
        let val = if prefs.borderless {
            format!("{sz}.Borderless")
        } else {
            sz.clone()
        };
        out.push(("PageSize".into(), val));
    }
    if let Some(ref mt) = prefs.media_type {
        out.push((mt.key.clone(), mt.current.clone()));
    }
    if let Some(ref q) = prefs.print_quality {
        out.push((q.key.clone(), q.current.clone()));
    }
    if let Some(ref cm) = prefs.color_model {
        out.push((cm.key.clone(), cm.current.clone()));
    }
    if let Some(ref dup) = prefs.duplex {
        out.push((dup.key.clone(), dup.current.clone()));
    }
    if let Some(ref slot) = prefs.input_slot {
        out.push((slot.key.clone(), slot.current.clone()));
    }
    if let Some(ref sc) = prefs.print_scaling {
        out.push((sc.key.clone(), sc.current.clone()));
    }
    if let Some(ref ri) = prefs.rendering_intent {
        out.push((ri.key.clone(), ri.current.clone()));
    }
    out.push(("orientation-requested".into(), prefs.orientation.clone()));
    out.push(("number-up".into(), prefs.number_up.to_string()));
    out
}

fn value_row(title: &str, subtitle: &str, value: &str) -> GtkBox {
    let val = Label::new(Some(value));
    val.add_css_class("privacy-row-meta");
    val.set_valign(Align::Center);
    val.set_halign(Align::End);
    val.set_hexpand(false);
    val.set_wrap(false);
    val.set_ellipsize(pango::EllipsizeMode::End);
    val.set_max_width_chars(30);
    val.set_selectable(false);
    if !value.is_empty() {
        val.set_tooltip_text(Some(value));
    }
    setting_row(title, subtitle, &val)
}

fn status_indicator(dot_variant: Option<&str>, text: &str) -> GtkBox {
    let wrap = GtkBox::new(Orientation::Horizontal, 6);
    wrap.set_valign(Align::Center);
    if let Some(variant) = dot_variant {
        let dot = GtkBox::new(Orientation::Horizontal, 0);
        dot.add_css_class("privacy-status-dot");
        dot.add_css_class(variant);
        dot.set_valign(Align::Center);
        wrap.append(&dot);
    }
    let lbl = Label::new(Some(text));
    lbl.add_css_class("privacy-status-text");
    if let Some(variant) = dot_variant
        && (variant == "ok" || variant == "warn")
    {
        lbl.add_css_class(variant);
    }
    lbl.set_valign(Align::Center);
    wrap.append(&lbl);
    wrap
}

fn footer_caption(text: &str) -> Label {
    let lbl = Label::new(Some(text));
    lbl.add_css_class("privacy-footer-caption");
    lbl.set_halign(Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    lbl
}

fn empty_card_hint(text: &str) -> Label {
    let lbl = Label::new(Some(text));
    lbl.add_css_class("cc-empty-hint");
    lbl.set_halign(Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    lbl
}

fn append_widget_rows<W: IsA<gtk4::Widget>>(card: &GtkBox, rows: Vec<W>) {
    for (idx, row) in rows.into_iter().enumerate() {
        if idx > 0 {
            card.append(&row_separator());
        }
        card.append(&row);
    }
}

fn clear_children(container: &GtkBox) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}
