//! Apple-Account / iCloud-style local User Profile page and shared media/SDDM sync helpers
//! for NEON DE Settings (`avatar.png`, `lock-wallpaper.jpg`, AccountsService, and SDDM theme).

use std::{
    cell::RefCell,
    f64::consts::PI,
    fs,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
};

use gtk4::{
    Align, Box as GtkBox, Button, DrawingArea, Entry, Label, Orientation, ScrolledWindow, cairo,
    gdk_pixbuf::{InterpType, Pixbuf},
    gio, prelude::*,
};
use neon_config::UserProfileConfig;

use crate::{
    state::SettingsController,
    ui::{
        append_rows, boxed_card, confirm_action_dialog, page_shell, row_separator, run_async,
        section_heading, setting_row, status_badge,
    },
};

pub const SDDM_THEME_DIR: &str = "/usr/share/sddm/themes/neon-macos";
pub const SDDM_THEME_WALLPAPER: &str = "/usr/share/sddm/themes/neon-macos/background.jpg";

/// Returns the NEON DE config directory (`~/.config/neon-de`).
pub fn neon_config_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("neon-de")
}

/// Returns the active user's login name (never empty).
pub fn current_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "user".into())
}

/// Resolves the best display name for the sidebar profile card & avatar initials.
pub fn resolve_display_name(profile: &UserProfileConfig) -> String {
    let configured = profile.display_name.trim();
    if !configured.is_empty() {
        return configured.to_string();
    }
    current_username()
}

/// Returns 1–2 uppercase initials derived from a name.
pub fn avatar_initials(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [] => "U".into(),
        [only] => only
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_else(|| "U".into()),
        [first, .., last] => {
            let a = first.chars().next().unwrap_or('U');
            let b = last.chars().next().unwrap_or(' ');
            format!("{a}{b}").to_uppercase()
        }
    }
}

/// Resolves the active local profile avatar path, checking `profile.avatar_path`, `~/.config/neon-de/avatar.png`,
/// and `~/.face` in order.
pub fn resolve_avatar_path(profile: &UserProfileConfig) -> Option<PathBuf> {
    if let Some(ref raw) = profile.avatar_path {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(p);
        }
    }
    let managed = neon_config_dir().join("avatar.png");
    if managed.is_file() {
        return Some(managed);
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let face = home.join(".face");
        if face.is_file() {
            return Some(face);
        }
    }
    None
}

/// Builds a crisp circular Cairo avatar widget with cover-cropped image or Apple-style gradient monogram.
pub fn build_circular_avatar(size_px: i32) -> (DrawingArea, Rc<RefCell<(Option<PathBuf>, String)>>) {
    let data = Rc::new(RefCell::new((None::<PathBuf>, "User".to_string())));
    let area = DrawingArea::new();
    area.set_content_width(size_px);
    area.set_content_height(size_px);
    area.set_size_request(size_px, size_px);
    area.set_halign(Align::Center);
    area.set_valign(Align::Center);
    area.set_hexpand(false);
    area.set_vexpand(false);

    let data_draw = Rc::clone(&data);
    area.set_draw_func(move |_widget, cr, w, h| {
        let d = (w.min(h) as f64).max(1.0);
        let cx = w as f64 * 0.5;
        let cy = h as f64 * 0.5;
        let r = d * 0.5 - 0.5;
        let (path_opt, name) = data_draw.borrow().clone();

        let _ = cr.save();
        cr.arc(cx, cy, r, 0.0, 2.0 * PI);
        cr.clip();

        let mut drew_image = false;
        if let Some(path) = path_opt
            && let Ok(pb) = Pixbuf::from_file(&path)
        {
            let pw = pb.width() as f64;
            let ph = pb.height() as f64;
            if pw > 0.0 && ph > 0.0 {
                let scale = (d / pw).max(d / ph);
                let tw = (pw * scale).round().max(1.0) as i32;
                let th = (ph * scale).round().max(1.0) as i32;
                if let Some(scaled) = pb.scale_simple(tw, th, InterpType::Bilinear) {
                    let ox = (w as f64 - tw as f64) * 0.5;
                    let oy = (h as f64 - th as f64) * 0.5;
                    cr.set_source_pixbuf(&scaled, ox, oy);
                    let _ = cr.paint();
                    drew_image = true;
                }
            }
        }

        if !drew_image {
            let grad = cairo::LinearGradient::new(0.0, 0.0, 0.0, h as f64);
            grad.add_color_stop_rgb(0.0, 0.36, 0.45, 0.62);
            grad.add_color_stop_rgb(1.0, 0.16, 0.21, 0.33);
            let _ = cr.set_source(&grad);
            let _ = cr.paint();

            let initials = avatar_initials(&name);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.96);
            cr.select_font_face("Inter Display", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
            cr.set_font_size(d * 0.38);
            if let Ok(ext) = cr.text_extents(&initials) {
                let tx = cx - (ext.width() * 0.5 + ext.x_bearing());
                let ty = cy - (ext.height() * 0.5 + ext.y_bearing());
                cr.move_to(tx, ty);
                let _ = cr.show_text(&initials);
            }
        }
        let _ = cr.restore();

        // Crisp subtle hairline ring
        cr.arc(cx, cy, r, 0.0, 2.0 * PI);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.22);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    });

    (area, data)
}

/// Center-crops `src` into a crisp 512×512 PNG saved to `~/.config/neon-de/avatar.png`
/// and mirrored to `~/.face` / `~/.face.icon`.
pub fn save_profile_avatar_and_icon(src: &Path) -> Result<PathBuf, String> {
    let pb = Pixbuf::from_file(src).map_err(|e| format!("Could not read image: {e}"))?;
    let w = pb.width();
    let h = pb.height();
    let side = w.min(h).max(1);
    let ox = (w - side) / 2;
    let oy = (h - side) / 2;
    let cropped = pb.new_subpixbuf(ox, oy, side, side);
    let scaled = cropped
        .scale_simple(512, 512, InterpType::Hyper)
        .ok_or_else(|| "Failed to scale profile picture".to_string())?;

    let dir = neon_config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create config dir: {e}"))?;
    let dst = dir.join("avatar.png");
    scaled
        .savev(&dst, "png", &[])
        .map_err(|e| format!("Failed to save avatar PNG: {e}"))?;

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let _ = fs::copy(&dst, home.join(".face"));
        let _ = fs::copy(&dst, home.join(".face.icon"));
    }
    Ok(dst)
}

/// Optimizes `src` to a crisp <=2560px JPEG saved at `~/.config/neon-de/lock-wallpaper.jpg`.
pub fn save_lock_screen_wallpaper(src: &Path) -> Result<PathBuf, String> {
    let pb = Pixbuf::from_file(src).map_err(|e| format!("Could not read wallpaper image: {e}"))?;
    let w = pb.width().max(1);
    let h = pb.height().max(1);
    let scaled = if w > 2560 {
        let nh = ((h as f64) * 2560.0 / (w as f64)).round().max(1.0) as i32;
        pb.scale_simple(2560, nh, InterpType::Hyper)
            .ok_or_else(|| "Failed to resize lock screen wallpaper".to_string())?
    } else {
        pb
    };

    let dir = neon_config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create config dir: {e}"))?;
    let dst = dir.join("lock-wallpaper.jpg");
    scaled
        .savev(&dst, "jpeg", &[("quality", "88")])
        .map_err(|e| format!("Failed to save lock screen wallpaper: {e}"))?;
    Ok(dst)
}

/// Syncs avatar, lock screen wallpaper, and/or display name to AccountsService & the installed
/// `neon-macos` SDDM theme via a single sanitized `pkexec` prompt (zero shell interpolation).
pub fn sync_to_sddm_via_pkexec(
    avatar_path: Option<&Path>,
    lock_wp_path: Option<&Path>,
    display_name: Option<&str>,
) -> Result<String, String> {
    let user = current_username();
    if user.is_empty()
        || !user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err("Invalid username for SDDM sync".into());
    }

    let avatar_arg = avatar_path
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let wp_arg = lock_wp_path
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name_arg = display_name
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.contains(':') && !s.contains('\n'))
        .unwrap_or("")
        .to_string();

    if avatar_arg.is_empty() && wp_arg.is_empty() && name_arg.is_empty() {
        return Err("Nothing to sync to the login screen yet.".into());
    }

    let script = r#"
set -eu
USER_NAME="$1"
AVATAR_SRC="$2"
WP_SRC="$3"
FULL_NAME="$4"
THEME_DIR="/usr/share/sddm/themes/neon-macos"

if [ -n "$AVATAR_SRC" ] && [ -f "$AVATAR_SRC" ]; then
    install -d -m 0755 /var/lib/AccountsService/icons /var/lib/AccountsService/users
    install -m 0644 "$AVATAR_SRC" "/var/lib/AccountsService/icons/${USER_NAME}"
    USER_FILE="/var/lib/AccountsService/users/${USER_NAME}"
    if [ -f "$USER_FILE" ]; then
        if grep -q '^Icon=' "$USER_FILE"; then
            sed -i "s|^Icon=.*|Icon=/var/lib/AccountsService/icons/${USER_NAME}|" "$USER_FILE"
        elif grep -q '^\[User\]' "$USER_FILE"; then
            sed -i "/^\[User\]/a Icon=/var/lib/AccountsService/icons/${USER_NAME}" "$USER_FILE"
        else
            printf '\n[User]\nIcon=/var/lib/AccountsService/icons/%s\n' "$USER_NAME" >> "$USER_FILE"
        fi
    else
        printf '[User]\nIcon=/var/lib/AccountsService/icons/%s\nSystemAccount=false\n' "$USER_NAME" > "$USER_FILE"
    fi
    chmod 0644 "$USER_FILE"
fi

if [ -n "$WP_SRC" ] && [ -f "$WP_SRC" ]; then
    if [ -d "$THEME_DIR" ]; then
        install -m 0644 "$WP_SRC" "${THEME_DIR}/background.jpg"
    else
        echo "MISSING_THEME" >&2
        exit 42
    fi
fi

if [ -n "$FULL_NAME" ] && command -v chfn >/dev/null 2>&1; then
    chfn -f "$FULL_NAME" "$USER_NAME" >/dev/null 2>&1 || true
fi
"#;

    let out = Command::new("pkexec")
        .args(["sh", "-c", script, "neon-sddm-sync", &user, &avatar_arg, &wp_arg, &name_arg])
        .output()
        .map_err(|e| format!("Failed to invoke pkexec: {e}"))?;

    if out.status.success() {
        return Ok("Applied to SDDM login & lock screen".into());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if stderr.contains("MISSING_THEME") {
        return Err(
            "Install the neon-macos SDDM theme first (./scripts/install-sddm.sh), then click Apply again."
                .into(),
        );
    }
    if out.status.code() == Some(126) || out.status.code() == Some(127) {
        return Err("Authentication canceled".into());
    }
    let msg = stderr.trim();
    if msg.is_empty() {
        Err("Failed to sync settings to SDDM".into())
    } else {
        Err(msg.to_string())
    }
}

/// Builds an image-only `FileDialog` filter for picking avatars and wallpapers.
pub fn image_file_filter() -> gtk4::FileFilter {
    let filter = gtk4::FileFilter::new();
    filter.set_name(Some("Images (PNG, JPEG, WebP)"));
    filter.add_mime_type("image/png");
    filter.add_mime_type("image/jpeg");
    filter.add_mime_type("image/webp");
    filter.add_pattern("*.png");
    filter.add_pattern("*.jpg");
    filter.add_pattern("*.jpeg");
    filter.add_pattern("*.webp");
    filter
}

/// Builds the macOS Apple-Account / iCloud-style User Profile settings page.
pub fn build_page(ctrl: Rc<SettingsController>) -> ScrolledWindow {
    let (scroller, page) = page_shell();

    let profile_now = ctrl.config.borrow().profile.clone();
    let user_login = current_username();
    let display_now = resolve_display_name(&profile_now);

    // ── Centered Apple-style Profile Hero ────────────────────────────────────
    let hero_box = GtkBox::new(Orientation::Vertical, 6);
    hero_box.set_halign(Align::Center);
    hero_box.set_margin_top(12);
    hero_box.set_margin_bottom(8);

    let (avatar_area, avatar_state) = build_circular_avatar(88);
    *avatar_state.borrow_mut() = (resolve_avatar_path(&profile_now), display_now.clone());

    let hero_name = Label::new(Some(if profile_now.created {
        &display_now
    } else {
        "Set Up NEON Profile"
    }));
    hero_name.add_css_class("settings-profile-hero-name");
    hero_name.set_halign(Align::Center);

    let hero_sub = Label::new(Some(if profile_now.created {
        if !profile_now.handle.trim().is_empty() {
            profile_now.handle.trim()
        } else {
            &user_login
        }
    } else {
        "Your name & photo appear in Settings and on the lock screen"
    }));
    hero_sub.add_css_class("settings-profile-hero-sub");
    hero_sub.set_halign(Align::Center);
    hero_sub.set_wrap(true);
    hero_sub.set_justify(gtk4::Justification::Center);

    let photo_btn_row = GtkBox::new(Orientation::Horizontal, 8);
    photo_btn_row.set_halign(Align::Center);
    photo_btn_row.set_margin_top(6);

    let choose_photo_btn = Button::with_label("Choose Photo…");
    choose_photo_btn.add_css_class("settings-secondary-btn");
    let remove_photo_btn = Button::with_label("Remove");
    remove_photo_btn.add_css_class("settings-secondary-btn");
    remove_photo_btn.set_visible(resolve_avatar_path(&profile_now).is_some());

    photo_btn_row.append(&choose_photo_btn);
    photo_btn_row.append(&remove_photo_btn);

    hero_box.append(&avatar_area);
    hero_box.append(&hero_name);
    hero_box.append(&hero_sub);
    hero_box.append(&photo_btn_row);
    page.append(&hero_box);

    // ── Profile Details Card (Create or Edit) ────────────────────────────────
    page.append(&section_heading(if profile_now.created {
        "Profile Information"
    } else {
        "Create Profile"
    }));

    let form_card = boxed_card();

    let name_entry = Entry::new();
    name_entry.add_css_class("settings-text-entry");
    name_entry.set_placeholder_text(Some("Full Name"));
    name_entry.set_width_chars(18);
    name_entry.set_text(if !profile_now.display_name.trim().is_empty() {
        &profile_now.display_name
    } else {
        ""
    });

    let handle_entry = Entry::new();
    handle_entry.add_css_class("settings-text-entry");
    handle_entry.set_placeholder_text(Some(&format!("{user_login}@neon-de")));
    handle_entry.set_width_chars(18);
    handle_entry.set_text(&profile_now.handle);

    let bio_entry = Entry::new();
    bio_entry.add_css_class("settings-text-entry");
    bio_entry.set_placeholder_text(Some("Optional note or tagline"));
    bio_entry.set_width_chars(18);
    bio_entry.set_text(&profile_now.bio);

    append_rows(
        &form_card,
        vec![
            setting_row("Full Name", "Shown in Settings and below your avatar", &name_entry),
            setting_row("Email or Handle", "Displayed beneath your profile name", &handle_entry),
            setting_row("About", "Short personal bio stored locally", &bio_entry),
        ],
    );
    page.append(&form_card);

    let action_row = GtkBox::new(Orientation::Horizontal, 8);
    action_row.set_halign(Align::End);
    action_row.set_margin_top(6);

    let delete_btn = Button::with_label("Reset Profile…");
    delete_btn.add_css_class("settings-secondary-btn");
    delete_btn.set_visible(profile_now.created);

    let save_btn = Button::with_label(if profile_now.created {
        "Save Profile"
    } else {
        "Create Profile"
    });
    save_btn.add_css_class("settings-primary-btn");

    action_row.append(&delete_btn);
    action_row.append(&save_btn);
    page.append(&action_row);

    // ── Login & Lock Screen (SDDM) Integration Card ──────────────────────────
    page.append(&section_heading("Login & Lock Screen"));
    let sddm_card = boxed_card();

    let sddm_installed = Path::new(SDDM_THEME_DIR).is_dir();
    let sddm_badge = status_badge(
        if sddm_installed {
            "Theme Installed"
        } else {
            "Not Installed"
        },
        if sddm_installed { "ok" } else { "unavailable" },
    );

    let sync_btn = Button::with_label("Apply to Lock Screen");
    sync_btn.add_css_class("settings-secondary-btn");

    let wp_jump_btn = Button::with_label("Lock Wallpaper…");
    wp_jump_btn.add_css_class("settings-secondary-btn");

    let sync_row_controls = GtkBox::new(Orientation::Horizontal, 8);
    sync_row_controls.set_halign(Align::End);
    sync_row_controls.set_valign(Align::Center);
    sync_row_controls.set_margin_top(8);
    sync_row_controls.set_margin_bottom(10);
    sync_row_controls.set_margin_start(12);
    sync_row_controls.set_margin_end(12);
    sync_row_controls.append(&wp_jump_btn);
    sync_row_controls.append(&sync_btn);

    sddm_card.append(&setting_row(
        "SDDM Theme Status",
        if sddm_installed {
            "neon-macos theme ready for avatar & wallpaper sync"
        } else {
            "Run ./scripts/install-sddm.sh to install the login screen"
        },
        &sddm_badge,
    ));
    sddm_card.append(&row_separator());
    let sync_info_row = GtkBox::new(Orientation::Vertical, 2);
    sync_info_row.add_css_class("settings-row");
    let sync_title = Label::new(Some("Lock Screen Sync"));
    sync_title.add_css_class("settings-row-title");
    sync_title.set_halign(Align::Start);
    let sync_desc = Label::new(Some(
        "Copies your profile photo, name, and lock wallpaper via AccountsService & SDDM",
    ));
    sync_desc.add_css_class("settings-row-desc");
    sync_desc.set_halign(Align::Start);
    sync_desc.set_wrap(true);
    sync_info_row.append(&sync_title);
    sync_info_row.append(&sync_desc);
    sddm_card.append(&sync_info_row);
    sddm_card.append(&row_separator());
    sddm_card.append(&sync_row_controls);
    page.append(&sddm_card);

    // ── Wire Photo Picker ────────────────────────────────────────────────────
    {
        let ctrl_c = Rc::clone(&ctrl);
        let av_state = Rc::clone(&avatar_state);
        let av_area = avatar_area.clone();
        let rm_btn = remove_photo_btn.clone();
        choose_photo_btn.connect_clicked(move |_| {
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&image_file_filter());
            let dialog = gtk4::FileDialog::builder()
                .title("Select Profile Picture")
                .modal(true)
                .filters(&filters)
                .build();
            let ctrl_in = Rc::clone(&ctrl_c);
            let av_state_in = Rc::clone(&av_state);
            let av_area_in = av_area.clone();
            let rm_in = rm_btn.clone();
            dialog.open(Some(&ctrl_c.window), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(src_path) = file.path()
                {
                    let ctrl_done = Rc::clone(&ctrl_in);
                    let av_state_done = Rc::clone(&av_state_in);
                    let av_area_done = av_area_in.clone();
                    let rm_done = rm_in.clone();
                    run_async(
                        move || save_profile_avatar_and_icon(&src_path),
                        move |result| match result {
                            Ok(saved_path) => {
                                let name = {
                                    let mut cfg = ctrl_done.config.borrow_mut();
                                    cfg.profile.avatar_path =
                                        Some(saved_path.to_string_lossy().to_string());
                                    resolve_display_name(&cfg.profile)
                                };
                                *av_state_done.borrow_mut() = (Some(saved_path), name);
                                av_area_done.queue_draw();
                                rm_done.set_visible(true);
                                ctrl_done.persist_and_sync(None, "Profile photo updated");
                                ctrl_done.notify_profile_changed();
                            }
                            Err(err) => ctrl_done.set_status_err(&err),
                        },
                    );
                }
            });
        });
    }

    // ── Wire Remove Photo ────────────────────────────────────────────────────
    {
        let ctrl_c = Rc::clone(&ctrl);
        let av_state = Rc::clone(&avatar_state);
        let av_area = avatar_area.clone();
        let rm_btn = remove_photo_btn.clone();
        remove_photo_btn.connect_clicked(move |_| {
            let managed = neon_config_dir().join("avatar.png");
            let _ = fs::remove_file(&managed);
            if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
                let _ = fs::remove_file(home.join(".face"));
                let _ = fs::remove_file(home.join(".face.icon"));
            }
            let name = {
                let mut cfg = ctrl_c.config.borrow_mut();
                cfg.profile.avatar_path = None;
                resolve_display_name(&cfg.profile)
            };
            *av_state.borrow_mut() = (None, name);
            av_area.queue_draw();
            rm_btn.set_visible(false);
            ctrl_c.persist_and_sync(None, "Profile photo removed");
            ctrl_c.notify_profile_changed();
        });
    }

    // ── Wire Save / Create Profile ───────────────────────────────────────────
    {
        let ctrl_c = Rc::clone(&ctrl);
        let name_e = name_entry.clone();
        let handle_e = handle_entry.clone();
        let bio_e = bio_entry.clone();
        let hero_n = hero_name.clone();
        let hero_s = hero_sub.clone();
        let av_state = Rc::clone(&avatar_state);
        let av_area = avatar_area.clone();
        let save_b = save_btn.clone();
        let del_b = delete_btn.clone();
        let user_fallback = user_login.clone();
        save_btn.connect_clicked(move |_| {
            let raw_name = name_e.text().trim().to_string();
            let raw_handle = handle_e.text().trim().to_string();
            let raw_bio = bio_e.text().trim().to_string();
            let final_name = if raw_name.is_empty() {
                user_fallback.clone()
            } else {
                raw_name
            };
            let was_created = {
                let mut cfg = ctrl_c.config.borrow_mut();
                let prev = cfg.profile.created;
                cfg.profile.created = true;
                cfg.profile.display_name = final_name.clone();
                cfg.profile.handle = raw_handle.clone();
                cfg.profile.bio = raw_bio;
                prev
            };
            let av_path = resolve_avatar_path(&ctrl_c.config.borrow().profile);
            *av_state.borrow_mut() = (av_path, final_name.clone());
            av_area.queue_draw();
            hero_n.set_text(&final_name);
            hero_s.set_text(if !raw_handle.is_empty() {
                &raw_handle
            } else {
                &user_fallback
            });
            save_b.set_label("Save Profile");
            del_b.set_visible(true);
            let msg = if was_created {
                "Profile saved"
            } else {
                "Profile created"
            };
            ctrl_c.persist_and_sync(None, msg);
            ctrl_c.notify_profile_changed();
        });
    }

    // ── Wire Reset Profile ───────────────────────────────────────────────────
    {
        let ctrl_c = Rc::clone(&ctrl);
        delete_btn.connect_clicked(move |_| {
            let ctrl_in = Rc::clone(&ctrl_c);
            confirm_action_dialog(
                &ctrl_c.window,
                "Reset NEON Profile?",
                "Clears your local profile name, handle, bio, and avatar from NEON Settings.",
                "Reset",
                true,
                move || {
                    let managed = neon_config_dir().join("avatar.png");
                    let _ = fs::remove_file(&managed);
                    ctrl_in.config.borrow_mut().profile = UserProfileConfig::default();
                    ctrl_in.persist_and_sync(None, "Profile reset");
                    ctrl_in.notify_profile_changed();
                    if let Some(cb) = ctrl_in.rebuild_page_cb.borrow().as_ref() {
                        cb("profile");
                    }
                },
            );
        });
    }

    // ── Wire Apply to Lock Screen (SDDM) ─────────────────────────────────────
    {
        let ctrl_c = Rc::clone(&ctrl);
        let btn_c = sync_btn.clone();
        sync_btn.connect_clicked(move |_| {
            let (avatar_p, lock_wp_p, disp_name) = {
                let cfg = ctrl_c.config.borrow();
                let av = resolve_avatar_path(&cfg.profile);
                let wp = cfg
                    .appearance
                    .lock_screen_wallpaper_path
                    .as_deref()
                    .map(PathBuf::from)
                    .filter(|p| p.is_file());
                let name = if cfg.profile.display_name.trim().is_empty() {
                    None
                } else {
                    Some(cfg.profile.display_name.trim().to_string())
                };
                (av, wp, name)
            };
            btn_c.set_sensitive(false);
            let btn_done = btn_c.clone();
            let ctrl_done = Rc::clone(&ctrl_c);
            run_async(
                move || {
                    sync_to_sddm_via_pkexec(
                        avatar_p.as_deref(),
                        lock_wp_p.as_deref(),
                        disp_name.as_deref(),
                    )
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(msg) => ctrl_done.set_status_ok(&msg),
                        Err(err) => ctrl_done.set_status_err(&err),
                    }
                },
            );
        });
    }

    // ── Wire Jump to Lock Wallpaper ──────────────────────────────────────────
    {
        let ctrl_c = Rc::clone(&ctrl);
        wp_jump_btn.connect_clicked(move |_| {
            if let Some(nav) = ctrl_c.navigate_cb.borrow().as_ref() {
                nav("appearance", Some("Lock Screen Wallpaper"));
            }
        });
    }

    scroller
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_initials_and_display_name_cleanly() {
        assert_eq!(avatar_initials("Satyajit Kalita"), "SK");
        assert_eq!(avatar_initials("satyajit"), "S");
        assert_eq!(avatar_initials(""), "U");

        let mut p = UserProfileConfig::default();
        p.display_name = "Satyajit Kalita".into();
        assert_eq!(resolve_display_name(&p), "Satyajit Kalita");
    }

    #[test]
    fn profile_and_lock_wallpaper_roundtrip_in_neon_config() {
        let mut cfg = neon_config::NeonConfig::default();
        cfg.profile.created = true;
        cfg.profile.display_name = "Satyajit Kalita".into();
        cfg.profile.handle = "satyajit@neon-de".into();
        cfg.appearance.lock_screen_wallpaper_path = Some("/tmp/lock.jpg".into());
        let raw = cfg.to_toml_string().unwrap();
        let parsed = neon_config::NeonConfig::from_toml_str(&raw).unwrap();
        assert_eq!(parsed.profile, cfg.profile);
        assert_eq!(
            parsed.appearance.lock_screen_wallpaper_path.as_deref(),
            Some("/tmp/lock.jpg")
        );
    }
}
