//! NEON DE Fullscreen Centered Liquid Glass Power Menu (`zwlr_layer_shell_v1` `Layer::Overlay`).
//!
//! Opens across the full display over a real GPU-blurred, contrast-balanced backdrop (rendered by
//! `neon-renderer` for the `"neon-power-menu"` namespace) with a cohesive Light/Dark frosted card:
//! - Main view: **Lock · Sleep · Log Out · Restart · Shut Down** with 4× supersampled Cairo icons
//! - Confirmation view: Smooth crossfade inside the same card when confirming Log Out, Restart,
//!   or Shut Down, keeping 100% consistent typography and contrast over any white or dark window.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, EventControllerKey, GestureClick,
    Label, Orientation, Stack, StackTransitionType, gdk, glib, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{EffectsInfo, IpcRequest};
use neon_system::{SystemAction, SystemActionSender};

use crate::{
    ipc_bridge::IpcCommandSender,
    qs_icons::{QsIconKind, QsVectorIcon},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfirmAction {
    LogOut,
    Restart,
    ShutDown,
}

impl ConfirmAction {
    fn title(self, is_android: bool) -> &'static str {
        if is_android {
            match self {
                Self::LogOut => "Sign out of your session?",
                Self::Restart => "Restart this device?",
                Self::ShutDown => "Power off this device?",
            }
        } else {
            match self {
                Self::LogOut => "Log out of your session?",
                Self::Restart => "Restart this computer?",
                Self::ShutDown => "Shut down this computer?",
            }
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::LogOut => "Open apps will close and you will return to the login screen.",
            Self::Restart => "Save your work before restarting to avoid losing changes.",
            Self::ShutDown => "Unsaved changes in open applications may be lost.",
        }
    }

    fn button_label(self, is_android: bool) -> &'static str {
        if is_android {
            match self {
                Self::LogOut => "Sign out",
                Self::Restart => "Restart",
                Self::ShutDown => "Power off",
            }
        } else {
            match self {
                Self::LogOut => "Log Out",
                Self::Restart => "Restart",
                Self::ShutDown => "Shut Down",
            }
        }
    }

    fn icon_kind(self) -> QsIconKind {
        match self {
            Self::LogOut => QsIconKind::LogOut,
            Self::Restart => QsIconKind::Refresh,
            Self::ShutDown => QsIconKind::Power,
        }
    }

    fn is_destructive(self) -> bool {
        matches!(self, Self::ShutDown)
    }
}

type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;

/// Fullscreen centered Liquid Glass Power Menu overlay with cohesive confirmation flow.
#[derive(Clone)]
pub struct PowerMenuOverlay {
    window: ApplicationWindow,
    ipc: IpcCommandSender,
    card: GtkBox,
    stack: Stack,
    title_lbl: Label,
    sub_lbl: Label,
    logout_lbl: Label,
    shutdown_lbl: Label,
    confirm_title: Label,
    ok_btn: Button,
    pending_action: Rc<RefCell<Option<ConfirmAction>>>,
    icons: Rc<Vec<QsVectorIcon>>,
    confirm_icon: QsVectorIcon,
    is_open: Rc<Cell<bool>>,
    is_android: Rc<Cell<bool>>,
    anim_gen: Rc<Cell<u64>>,
    motion_enabled: Rc<Cell<bool>>,
    speed_scale: Rc<Cell<f64>>,
    on_before_open: VoidCallback,
}

impl PowerMenuOverlay {
    pub fn build(app: &Application, ipc: IpcCommandSender, sys_tx: SystemActionSender) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Power Menu")
            .decorated(false)
            .build();
        window.add_css_class("neon-powermenu-window");

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-power-menu"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let is_open = Rc::new(Cell::new(false));
        let anim_gen = Rc::new(Cell::new(0u64));
        let pending_action: Rc<RefCell<Option<ConfirmAction>>> = Rc::new(RefCell::new(None));

        // Fullscreen dimmed backdrop (real GPU blur is rendered behind this layer by neon-renderer)
        let backdrop = GtkBox::new(Orientation::Vertical, 0);
        backdrop.add_css_class("neon-power-menu-backdrop");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);
        backdrop.set_halign(Align::Fill);
        backdrop.set_valign(Align::Fill);

        // Cohesive centered Liquid Glass card readable over both pure white and dark apps
        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("neon-power-menu-card");
        card.add_css_class("pm-closed");
        card.set_halign(Align::Center);
        card.set_valign(Align::Center);
        card.set_hexpand(false);
        card.set_vexpand(false);

        let stack = Stack::new();
        stack.set_transition_type(StackTransitionType::Crossfade);
        stack.set_transition_duration(180);
        stack.set_vhomogeneous(false);
        stack.set_hhomogeneous(true);

        // =====================================================================
        // Page 1: Main Power Actions Grid
        // =====================================================================
        let main_page = GtkBox::new(Orientation::Vertical, 18);
        main_page.add_css_class("neon-pm-page");

        let header = GtkBox::new(Orientation::Horizontal, 8);
        header.add_css_class("neon-pm-header");
        header.set_valign(Align::Center);

        let title_col = GtkBox::new(Orientation::Vertical, 2);
        title_col.set_hexpand(true);
        title_col.set_halign(Align::Start);

        let title_lbl = Label::new(Some("Power Options"));
        title_lbl.add_css_class("neon-pm-title");
        title_lbl.set_halign(Align::Start);

        let sub_lbl = Label::new(Some("Choose a session or system action"));
        sub_lbl.add_css_class("neon-pm-subtitle");
        sub_lbl.set_halign(Align::Start);

        title_col.append(&title_lbl);
        title_col.append(&sub_lbl);

        let close_btn = Button::new();
        close_btn.add_css_class("neon-pm-close-btn");
        close_btn.set_size_request(28, 28);
        close_btn.set_halign(Align::End);
        close_btn.set_valign(Align::Start);
        close_btn.set_tooltip_text(Some("Close (Esc)"));
        let close_icon = QsVectorIcon::new(QsIconKind::Close, 12);
        close_btn.set_child(Some(close_icon.widget()));

        header.append(&title_col);
        header.append(&close_btn);
        main_page.append(&header);

        let btn_row = GtkBox::new(Orientation::Horizontal, 10);
        btn_row.set_homogeneous(true);
        btn_row.set_halign(Align::Center);
        btn_row.set_valign(Align::Center);

        let (lock_btn, lock_ic, _lock_lbl) = build_pm_button(QsIconKind::Lock, "Lock", false);
        lock_btn.add_css_class("pm-btn-0");
        let (sleep_btn, sleep_ic, _sleep_lbl) = build_pm_button(QsIconKind::Moon, "Sleep", false);
        sleep_btn.add_css_class("pm-btn-1");
        let (logout_btn, logout_ic, logout_lbl) =
            build_pm_button(QsIconKind::LogOut, "Log Out", false);
        logout_btn.add_css_class("pm-btn-2");
        let (restart_btn, restart_ic, _restart_lbl) =
            build_pm_button(QsIconKind::Refresh, "Restart", false);
        restart_btn.add_css_class("pm-btn-3");
        restart_btn.add_css_class("restart");
        restart_btn.add_css_class("primary-action");
        let (shutdown_btn, shutdown_ic, shutdown_lbl) =
            build_pm_button(QsIconKind::Power, "Shut Down", true);
        shutdown_btn.add_css_class("pm-btn-4");

        btn_row.append(&lock_btn);
        btn_row.append(&sleep_btn);
        btn_row.append(&logout_btn);
        btn_row.append(&restart_btn);
        btn_row.append(&shutdown_btn);
        main_page.append(&btn_row);

        let hint_label = Label::new(Some("Press Esc or click outside to close"));
        hint_label.add_css_class("neon-pm-hint");
        hint_label.set_halign(Align::Center);
        main_page.append(&hint_label);

        stack.add_named(&main_page, Some("main"));

        // =====================================================================
        // Page 2: Focused Theme-Matched Confirmation View
        // =====================================================================
        let confirm_page = GtkBox::new(Orientation::Vertical, 14);
        confirm_page.add_css_class("neon-pm-confirm-page");
        confirm_page.set_halign(Align::Center);
        confirm_page.set_valign(Align::Center);

        let confirm_badge = GtkBox::new(Orientation::Horizontal, 0);
        confirm_badge.add_css_class("neon-pm-confirm-badge");
        confirm_badge.set_size_request(56, 56);
        confirm_badge.set_halign(Align::Center);
        confirm_badge.set_valign(Align::Center);
        let confirm_icon = QsVectorIcon::new(QsIconKind::Power, 24);
        confirm_icon.widget().set_hexpand(true);
        confirm_icon.widget().set_vexpand(true);
        confirm_badge.append(confirm_icon.widget());

        let confirm_title = Label::new(Some("Shut down this computer?"));
        confirm_title.add_css_class("neon-pm-confirm-title");
        confirm_title.set_halign(Align::Center);

        let confirm_sub = Label::new(Some("Unsaved changes in open applications may be lost."));
        confirm_sub.add_css_class("neon-pm-confirm-sub");
        confirm_sub.set_halign(Align::Center);
        confirm_sub.set_wrap(true);
        confirm_sub.set_max_width_chars(44);
        confirm_sub.set_justify(gtk4::Justification::Center);

        let confirm_actions = GtkBox::new(Orientation::Horizontal, 10);
        confirm_actions.add_css_class("neon-pm-confirm-actions");
        confirm_actions.set_homogeneous(true);
        confirm_actions.set_halign(Align::Center);

        let cancel_btn = Button::with_label("Cancel");
        cancel_btn.add_css_class("neon-pm-cancel-btn");
        cancel_btn.set_size_request(132, 38);

        let ok_btn = Button::with_label("Shut Down");
        ok_btn.add_css_class("neon-pm-confirm-btn");
        ok_btn.set_size_request(132, 38);

        confirm_actions.append(&cancel_btn);
        confirm_actions.append(&ok_btn);

        confirm_page.append(&confirm_badge);
        confirm_page.append(&confirm_title);
        confirm_page.append(&confirm_sub);
        confirm_page.append(&confirm_actions);

        stack.add_named(&confirm_page, Some("confirm"));
        stack.set_visible_child_name("main");

        card.append(&stack);

        // Center the card vertically and horizontally inside the fullscreen backdrop
        let center_wrap = GtkBox::new(Orientation::Vertical, 0);
        center_wrap.set_hexpand(true);
        center_wrap.set_vexpand(true);
        center_wrap.set_halign(Align::Center);
        center_wrap.set_valign(Align::Center);
        center_wrap.append(&card);

        backdrop.append(&center_wrap);
        window.set_child(Some(&backdrop));
        window.set_visible(false);

        let icons = Rc::new(vec![
            close_icon,
            lock_ic,
            sleep_ic,
            logout_ic,
            restart_ic,
            shutdown_ic,
        ]);

        let is_android = Rc::new(Cell::new(false));
        let menu = Self {
            window,
            ipc: ipc.clone(),
            card,
            stack,
            title_lbl,
            sub_lbl,
            logout_lbl,
            shutdown_lbl,
            confirm_title: confirm_title.clone(),
            ok_btn: ok_btn.clone(),
            pending_action,
            icons,
            confirm_icon: confirm_icon.clone(),
            is_open,
            is_android: Rc::clone(&is_android),
            anim_gen,
            motion_enabled: Rc::new(Cell::new(true)),
            speed_scale: Rc::new(Cell::new(1.0)),
            on_before_open: Rc::new(RefCell::new(None)),
        };

        // Close button
        {
            let m = menu.clone();
            close_btn.connect_clicked(move |_| m.close());
        }

        // Direct actions: Lock & Sleep
        {
            let m = menu.clone();
            let ipc_c = ipc.clone();
            lock_btn.connect_clicked(move |_| {
                m.close();
                ipc_c.send(IpcRequest::LockSession);
            });
        }
        {
            let m = menu.clone();
            let tx = sys_tx.clone();
            sleep_btn.connect_clicked(move |_| {
                m.close();
                tx.send(SystemAction::InvokePowerAction("Suspend".into()));
            });
        }

        // Confirmed actions: Log Out, Restart, Shut Down
        for (btn, act) in [
            (&logout_btn, ConfirmAction::LogOut),
            (&restart_btn, ConfirmAction::Restart),
            (&shutdown_btn, ConfirmAction::ShutDown),
        ] {
            let pending = Rc::clone(&menu.pending_action);
            let stack_c = menu.stack.clone();
            let badge_c = confirm_badge.clone();
            let icon_c = confirm_icon.clone();
            let title_c = confirm_title.clone();
            let sub_c = confirm_sub.clone();
            let ok_c = ok_btn.clone();
            let android_c = Rc::clone(&is_android);
            btn.connect_clicked(move |_| {
                let android = android_c.get();
                *pending.borrow_mut() = Some(act);
                title_c.set_text(act.title(android));
                sub_c.set_text(act.subtitle());
                ok_c.set_label(act.button_label(android));
                icon_c.set_kind(act.icon_kind());
                if act.is_destructive() {
                    ok_c.add_css_class("danger");
                    badge_c.add_css_class("danger");
                } else {
                    ok_c.remove_css_class("danger");
                    badge_c.remove_css_class("danger");
                }
                icon_c.widget().queue_draw();
                stack_c.set_visible_child_name("confirm");
            });
        }

        // Back / Cancel from confirmation returns smoothly to the 5-action grid
        {
            let pending = Rc::clone(&menu.pending_action);
            let stack_c = menu.stack.clone();
            cancel_btn.connect_clicked(move |_| {
                *pending.borrow_mut() = None;
                stack_c.set_visible_child_name("main");
            });
        }

        // Execute confirmed action
        let execute_confirmed: Rc<dyn Fn()> = {
            let m = menu.clone();
            let pending = Rc::clone(&menu.pending_action);
            let tx = sys_tx;
            Rc::new(move || {
                let Some(act) = pending.borrow_mut().take() else {
                    return;
                };
                m.close();
                match act {
                    ConfirmAction::LogOut => tx.send(SystemAction::LogOut),
                    ConfirmAction::Restart => {
                        tx.send(SystemAction::InvokePowerAction("Reboot".into()))
                    }
                    ConfirmAction::ShutDown => {
                        tx.send(SystemAction::InvokePowerAction("PowerOff".into()))
                    }
                }
            })
        };
        {
            let run = Rc::clone(&execute_confirmed);
            ok_btn.connect_clicked(move |_| run());
        }

        // Click anywhere outside the centered card dismisses the Power Menu
        {
            let click = GestureClick::new();
            click.set_button(0);
            let m = menu.clone();
            let card_c = menu.card.clone();
            let backdrop_c = backdrop.clone();
            click.connect_pressed(move |_, _, x, y| {
                if !m.is_open.get() {
                    return;
                }
                let inside = card_c
                    .compute_bounds(&backdrop_c)
                    .map(|b| {
                        x >= f64::from(b.x())
                            && x <= f64::from(b.x() + b.width())
                            && y >= f64::from(b.y())
                            && y <= f64::from(b.y() + b.height())
                    })
                    .unwrap_or(true);
                if !inside {
                    m.close();
                }
            });
            backdrop.add_controller(click);
        }

        // Escape backs out of confirmation first, then dismisses; Return executes confirmation
        {
            let key_ctrl = EventControllerKey::new();
            let m = menu.clone();
            let run = Rc::clone(&execute_confirmed);
            key_ctrl.connect_key_pressed(move |_, key, _, _| {
                if !m.is_open.get() {
                    return glib::Propagation::Proceed;
                }
                if key == gdk::Key::Escape {
                    if m.pending_action.borrow_mut().take().is_some() {
                        m.stack.set_visible_child_name("main");
                    } else {
                        m.close();
                    }
                    return glib::Propagation::Stop;
                }
                if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                    && m.pending_action.borrow().is_some()
                {
                    run();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            menu.window.add_controller(key_ctrl);
        }

        menu
    }

    pub fn set_on_before_open<F: Fn() + 'static>(&self, cb: F) {
        *self.on_before_open.borrow_mut() = Some(Box::new(cb));
    }

    /// Switches live between macOS Liquid Glass Power Menu (`is_android == false`)
    /// and Android Material 3 Expressive Power Sheet (`is_android == true`).
    pub fn set_ui_style(&self, is_android: bool) {
        if self.is_android.get() == is_android {
            return;
        }
        self.is_android.set(is_android);
        if is_android {
            self.window.add_css_class("ui-android");
            self.card.add_css_class("ui-android");
            self.title_lbl.set_text("Power");
            self.sub_lbl.set_text("Choose a power or session action");
            self.logout_lbl.set_text("Sign out");
            self.shutdown_lbl.set_text("Power off");
        } else {
            self.window.remove_css_class("ui-android");
            self.card.remove_css_class("ui-android");
            self.title_lbl.set_text("Power Options");
            self.sub_lbl.set_text("Choose a session or system action");
            self.logout_lbl.set_text("Log Out");
            self.shutdown_lbl.set_text("Shut Down");
        }
        if let Some(act) = *self.pending_action.borrow() {
            self.confirm_title.set_text(act.title(is_android));
            self.ok_btn.set_label(act.button_label(is_android));
        }
        self.queue_icon_redraw();
        self.window.queue_draw();
    }

    pub fn update_effects(&self, effects: &EffectsInfo) {
        self.motion_enabled
            .set(effects.enabled && !effects.reduced_motion);
        self.speed_scale.set(effects.speed_scale.clamp(0.5, 2.5));
        let dur = if self.motion_enabled.get() {
            ((180.0 / self.speed_scale.get()).round() as u32).clamp(90, 320)
        } else {
            0
        };
        self.stack.set_transition_duration(dur);
    }

    fn queue_icon_redraw(&self) {
        for ic in self.icons.iter() {
            ic.widget().queue_draw();
        }
        self.confirm_icon.widget().queue_draw();
    }

    pub fn open(&self) {
        if let Some(cb) = self.on_before_open.borrow().as_ref() {
            cb();
        }
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.is_open.set(true);
        *self.pending_action.borrow_mut() = None;
        self.stack.set_visible_child_name("main");
        self.queue_icon_redraw();

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }

        self.card.remove_css_class("pm-open");
        self.card.remove_css_class("pm-closing");
        self.card.add_css_class("pm-closed");

        self.ipc.send(IpcRequest::AnimateOverlay {
            namespace: "neon-power-menu".into(),
            opening: true,
        });
        self.window.set_visible(true);
        self.window.present();

        let gen_c = Rc::clone(&self.anim_gen);
        self.card.add_tick_callback(move |w, _| {
            if gen_c.get() == epoch {
                w.remove_css_class("pm-closed");
                w.add_css_class("pm-open");
            }
            glib::ControlFlow::Break
        });
    }

    pub fn close_immediate(&self) {
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.is_open.set(false);
        *self.pending_action.borrow_mut() = None;
        self.stack.set_visible_child_name("main");
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.card.remove_css_class("pm-open");
        self.card.remove_css_class("pm-closing");
        self.card.add_css_class("pm-closed");
        self.window.set_visible(false);
    }

    pub fn close(&self) {
        if !self.is_open.get() && !self.window.is_visible() {
            return;
        }
        if !self.motion_enabled.get() {
            self.close_immediate();
            return;
        }
        let epoch = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(epoch);
        self.is_open.set(false);
        *self.pending_action.borrow_mut() = None;

        self.card.remove_css_class("pm-open");
        self.card.add_css_class("pm-closing");

        self.ipc.send(IpcRequest::AnimateOverlay {
            namespace: "neon-power-menu".into(),
            opening: false,
        });

        let speed = self.speed_scale.get().clamp(0.5, 2.5);
        let hide_ms = ((200.0 / speed).round() as u64).clamp(85, 420);

        let win = self.window.clone();
        let card = self.card.clone();
        let stack = self.stack.clone();
        let gen_c = Rc::clone(&self.anim_gen);
        glib::timeout_add_local_once(Duration::from_millis(hide_ms), move || {
            if gen_c.get() == epoch {
                if gtk4_layer_shell::is_supported() {
                    win.set_keyboard_mode(KeyboardMode::None);
                }
                stack.set_visible_child_name("main");
                card.remove_css_class("pm-closing");
                card.add_css_class("pm-closed");
                win.set_visible(false);
            }
        });
    }
}

fn build_pm_button(kind: QsIconKind, label: &str, danger: bool) -> (Button, QsVectorIcon, Label) {
    let btn = Button::new();
    btn.add_css_class("neon-pm-action-btn");
    if danger {
        btn.add_css_class("danger");
    }
    btn.set_size_request(102, 108);

    let col = GtkBox::new(Orientation::Vertical, 10);
    col.set_halign(Align::Center);
    col.set_valign(Align::Center);
    col.set_hexpand(true);
    col.set_vexpand(true);

    let well = GtkBox::new(Orientation::Horizontal, 0);
    well.add_css_class("neon-pm-icon-well");
    well.set_size_request(52, 52);
    well.set_halign(Align::Center);
    well.set_valign(Align::Center);

    let icon = QsVectorIcon::new(kind, 22);
    icon.add_css_class("neon-pm-icon");
    icon.widget().set_hexpand(true);
    icon.widget().set_vexpand(true);
    well.append(icon.widget());

    let lbl = Label::new(Some(label));
    lbl.add_css_class("neon-pm-action-lbl");
    lbl.set_halign(Align::Center);

    col.append(&well);
    col.append(&lbl);
    btn.set_child(Some(&col));
    (btn, icon, lbl)
}

#[cfg(test)]
mod tests {
    #[test]
    fn power_menu_styles_guarantee_light_and_dark_contrast() {
        let light_css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo {
                theme: "neon_light".into(),
                ..Default::default()
            },
            &neon_ipc::EffectsInfo::default(),
        );
        let dark_css = crate::style::build_shell_css(
            &neon_ipc::AppearanceInfo {
                theme: "neon_dark".into(),
                ..Default::default()
            },
            &neon_ipc::EffectsInfo::default(),
        );

        for css in [&light_css, &dark_css] {
            // Card must have a real frosted background (never transparent floating white text)
            let card_pos = css.find(".neon-power-menu-card {").expect("pm card rule");
            let card_block = &css[card_pos..card_pos + 280];
            assert!(!card_block.contains("background-color: transparent;"));
            assert!(card_block.contains("border-radius: 26px;"));
            // Labels must inherit theme primary foreground instead of hardcoded #FFFFFF
            let lbl_pos = css.find(".neon-pm-action-lbl {").expect("pm label rule");
            let lbl_block = &css[lbl_pos..lbl_pos + 160];
            assert!(!lbl_block.contains("color: #FFFFFF;"));
            assert!(!lbl_block.contains("text-shadow:"));
            // Confirmation view uses consistent theme tokens with no dark-navy hardcoded bar
            assert!(!css.contains("rgba(15, 20, 32, 0.55)"));
            assert!(css.contains(".neon-pm-confirm-title {"));
            assert!(css.contains("button.neon-pm-cancel-btn {"));
            assert!(css.contains("button.neon-pm-confirm-btn {"));
        }
        // Light mode scrim must dim white windows (never pale light-blue mist)
        assert!(light_css.contains("rgba(15, 23, 42, 0.28)"));
    }

    #[test]
    fn power_menu_confirm_labels_adapt_to_android_and_macos() {
        use super::ConfirmAction;
        assert_eq!(ConfirmAction::ShutDown.button_label(false), "Shut Down");
        assert_eq!(ConfirmAction::ShutDown.button_label(true), "Power off");
        assert_eq!(ConfirmAction::LogOut.button_label(false), "Log Out");
        assert_eq!(ConfirmAction::LogOut.button_label(true), "Sign out");
        assert_eq!(ConfirmAction::Restart.button_label(true), "Restart");
        assert!(ConfirmAction::ShutDown.title(true).contains("Power off"));
        assert!(ConfirmAction::ShutDown.title(false).contains("Shut down"));
    }
}
