//! macOS Quick Look style multi-format preview overlay for NEON Files & Desktop.
//!
//! Integrates with:
//! - NEON Files (`org.gnome.NautilusPreviewer2` via `neon-system::previewer`) for `Ctrl+Space`,
//!   `Space`, and right-click `"Quick Look"` across single or multi-file selections
//! - NEON Desktop (`WallpaperLayer` & `ContextMenuOverlay`) for selected desktop items
//!
//! Renders images, video/audio (`gtk4::MediaFile` backed by GStreamer + `ffprobe`/`ffmpeg` cover
//! art & metadata), multi-page PDFs (`pdfinfo`/`pdftoppm`), source/config/text files (with UTF-8
//! content sniffing), archive contents (`tar`/`zip`/`7z`), directories, and generic binaries.

use std::{
    cell::{Cell, RefCell},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, ContentFit, GestureClick,
    IconLookupFlags, IconTheme, Image, Label, MediaFile, MediaStream, Orientation, Picture, Scale,
    ScrolledWindow, Separator, TextBuffer, TextView, Video, WrapMode, gdk, gdk_pixbuf, gio, glib,
    pango, prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{AppearanceInfo, DesktopSnapshot, EffectsInfo};
use neon_system::previewer::PreviewerDaemonHandle;
use tracing::debug;

use crate::{
    desktop_apps::guess_mime_type,
    file_ops::{icon_for_path, open_path},
    island_visuals::Spring1D,
    qs_icons::{QsIconKind, QsVectorIcon},
};

const COMPACT_CARD_W: i32 = 760;
const COMPACT_CARD_H: i32 = 540;
const EXPANDED_CARD_W: i32 = 1040;
const EXPANDED_CARD_H: i32 = 720;
const MAX_TEXT_PREVIEW_BYTES: usize = 256 * 1024;
const MAX_DIR_ITEMS: usize = 200;

/// GTK `GtkDirectionType` numeric discriminants emitted via `SelectionEvent`.
const GTK_DIR_UP: u32 = 2;
const GTK_DIR_DOWN: u32 = 3;
const GTK_DIR_LEFT: u32 = 4;
const GTK_DIR_RIGHT: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Folder,
    Image,
    Video,
    Audio,
    Pdf,
    Text,
    Archive,
    Generic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewOrigin {
    Nautilus,
    Desktop,
}

#[derive(Debug, Clone, Default)]
struct MediaProbeMeta {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    codec: Option<String>,
    resolution: Option<String>,
    duration_secs: Option<f64>,
    sample_rate: Option<String>,
    bitrate_kbps: Option<u64>,
    cover_art_path: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
struct PdfProbeMeta {
    pages: u32,
    title: Option<String>,
    author: Option<String>,
}

enum AsyncPreviewResult {
    MediaProbe {
        gen_id: u64,
        meta: MediaProbeMeta,
    },
    PdfReady {
        meta: PdfProbeMeta,
        page_num: u32,
        page_png: Option<PathBuf>,
    },
    PdfPage {
        page_num: u32,
        total_pages: u32,
        page_png: Option<PathBuf>,
    },
    ArchiveList {
        entries: Vec<String>,
        total_count: usize,
    },
    GenericInfo {
        description: String,
    },
}

type VoidCallback = Rc<RefCell<Option<Box<dyn Fn()>>>>;
type StepDesktopCallback = Rc<RefCell<Option<Box<dyn Fn(i32, i32) -> Vec<PathBuf>>>>>;
type PdfPageStepper = Rc<RefCell<Option<Box<dyn Fn(i32) -> bool>>>>;

struct ExpandSizeSpring {
    w: Spring1D,
    h: Spring1D,
    animating: bool,
    last_frame_us: Option<i64>,
    epoch: u64,
}

/// Centered frosted Quick Look preview window (`Layer::Overlay`) for `neon-shell`.
#[derive(Clone)]
pub struct QuickLookOverlay {
    window: ApplicationWindow,
    backdrop: GtkBox,
    card: GtkBox,
    title_lbl: Label,
    subtitle_lbl: Label,
    kind_badge: Label,
    counter_badge: Label,
    prev_btn: Button,
    next_btn: Button,
    expand_btn: Button,
    expand_icon: QsVectorIcon,
    open_btn: Button,
    body_box: GtkBox,
    strip_scroll: ScrolledWindow,
    strip_box: GtkBox,
    paths: Rc<RefCell<Vec<PathBuf>>>,
    active_idx: Rc<Cell<usize>>,
    origin: Rc<Cell<PreviewOrigin>>,
    is_open: Rc<Cell<bool>>,
    is_expanded: Rc<Cell<bool>>,
    is_android: Rc<Cell<bool>>,
    motion_enabled: Rc<Cell<bool>>,
    speed_scale: Rc<Cell<f64>>,
    anim_gen: Rc<Cell<u64>>,
    size_spring: Rc<RefCell<ExpandSizeSpring>>,
    render_gen: Arc<AtomicU64>,
    active_media: Rc<RefCell<Option<MediaFile>>>,
    temp_dir: PathBuf,
    dbus_handle: Rc<RefCell<Option<PreviewerDaemonHandle>>>,
    on_before_open: VoidCallback,
    on_step_desktop: StepDesktopCallback,
    pdf_page_stepper: PdfPageStepper,
}

impl QuickLookOverlay {
    pub fn build(app: &Application) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON Quick Look")
            .decorated(false)
            .build();
        window.add_css_class("neon-quicklook-window");

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-quicklook"));
            window.set_layer(Layer::Overlay);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::None);
        }

        let backdrop = GtkBox::new(Orientation::Vertical, 0);
        backdrop.add_css_class("neon-quicklook-backdrop");
        backdrop.add_css_class("ql-closed");
        backdrop.set_hexpand(true);
        backdrop.set_vexpand(true);
        backdrop.set_halign(Align::Fill);
        backdrop.set_valign(Align::Fill);

        let (init_w, init_h) = clamped_card_size(false);
        let card = GtkBox::new(Orientation::Vertical, 0);
        card.add_css_class("neon-quicklook-card");
        card.add_css_class("ql-closed");
        card.set_size_request(init_w, init_h);
        card.set_halign(Align::Center);
        card.set_valign(Align::Center);
        card.set_hexpand(false);
        card.set_vexpand(true);

        // Sleek Compact Header Bar
        let header = GtkBox::new(Orientation::Horizontal, 7);
        header.add_css_class("neon-quicklook-header");
        header.set_valign(Align::Center);

        let kind_badge = Label::new(Some("FILE"));
        kind_badge.add_css_class("neon-quicklook-badge");
        kind_badge.set_valign(Align::Center);

        let title_col = GtkBox::new(Orientation::Vertical, 0);
        title_col.set_hexpand(true);
        title_col.set_valign(Align::Center);

        let title_lbl = Label::new(Some("Quick Look"));
        title_lbl.add_css_class("neon-quicklook-title");
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(pango::EllipsizeMode::Middle);

        let subtitle_lbl = Label::new(None);
        subtitle_lbl.add_css_class("neon-quicklook-sub");
        subtitle_lbl.set_xalign(0.0);
        subtitle_lbl.set_ellipsize(pango::EllipsizeMode::End);

        title_col.append(&title_lbl);
        title_col.append(&subtitle_lbl);

        let counter_badge = Label::new(None);
        counter_badge.add_css_class("neon-quicklook-counter");
        counter_badge.set_valign(Align::Center);
        counter_badge.set_visible(false);

        let nav_pair = GtkBox::new(Orientation::Horizontal, 4);
        nav_pair.set_valign(Align::Center);

        let (prev_btn, _) = build_circle_icon_btn(
            QsIconKind::ChevronLeft,
            26,
            13,
            "neon-quicklook-icon-btn",
            "Previous file",
        );
        let (next_btn, _) = build_circle_icon_btn(
            QsIconKind::ChevronRight,
            26,
            13,
            "neon-quicklook-icon-btn",
            "Next file",
        );
        nav_pair.append(&prev_btn);
        nav_pair.append(&next_btn);

        let (expand_btn, expand_icon) = build_circle_icon_btn(
            QsIconKind::Expand,
            26,
            12,
            "neon-quicklook-icon-btn",
            "Toggle expanded preview",
        );

        let open_btn = Button::with_label("Open");
        open_btn.add_css_class("neon-quicklook-primary-btn");
        open_btn.set_hexpand(false);
        open_btn.set_vexpand(false);
        open_btn.set_halign(Align::Center);
        open_btn.set_valign(Align::Center);
        open_btn.set_tooltip_text(Some("Open with default application"));

        let (close_btn, _) = build_circle_icon_btn(
            QsIconKind::Close,
            26,
            11,
            "neon-quicklook-close-btn",
            "Close",
        );

        header.append(&kind_badge);
        header.append(&title_col);
        header.append(&counter_badge);
        header.append(&nav_pair);
        header.append(&expand_btn);
        header.append(&open_btn);
        header.append(&close_btn);
        card.append(&header);

        let top_sep = Separator::new(Orientation::Horizontal);
        top_sep.add_css_class("neon-quicklook-sep");
        card.append(&top_sep);

        // Main Preview Content Area
        let body_box = GtkBox::new(Orientation::Vertical, 0);
        body_box.add_css_class("neon-quicklook-body");
        body_box.set_hexpand(true);
        body_box.set_vexpand(true);
        card.append(&body_box);

        // Multi-file switcher strip (visible when 2+ selected files are previewed)
        let strip_box = GtkBox::new(Orientation::Horizontal, 6);
        strip_box.add_css_class("neon-quicklook-strip");
        let strip_scroll = ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .build();
        strip_scroll.add_css_class("neon-quicklook-strip-scroll");
        strip_scroll.set_child(Some(&strip_box));
        strip_scroll.set_visible(false);
        card.append(&strip_scroll);

        backdrop.append(&card);
        window.set_child(Some(&backdrop));
        window.set_visible(false);

        let temp_dir = std::env::temp_dir().join(format!("neon-quicklook-{}", std::process::id()));

        let overlay = Self {
            window,
            backdrop,
            card,
            title_lbl,
            subtitle_lbl,
            kind_badge,
            counter_badge,
            prev_btn,
            next_btn,
            expand_btn,
            expand_icon,
            open_btn,
            body_box,
            strip_scroll,
            strip_box,
            paths: Rc::new(RefCell::new(Vec::new())),
            active_idx: Rc::new(Cell::new(0)),
            origin: Rc::new(Cell::new(PreviewOrigin::Desktop)),
            is_open: Rc::new(Cell::new(false)),
            is_expanded: Rc::new(Cell::new(false)),
            is_android: Rc::new(Cell::new(false)),
            motion_enabled: Rc::new(Cell::new(true)),
            speed_scale: Rc::new(Cell::new(1.0)),
            anim_gen: Rc::new(Cell::new(0)),
            size_spring: Rc::new(RefCell::new(ExpandSizeSpring {
                w: Spring1D::new(f64::from(init_w)),
                h: Spring1D::new(f64::from(init_h)),
                animating: false,
                last_frame_us: None,
                epoch: 0,
            })),
            render_gen: Arc::new(AtomicU64::new(0)),
            active_media: Rc::new(RefCell::new(None)),
            temp_dir,
            dbus_handle: Rc::new(RefCell::new(None)),
            on_before_open: Rc::new(RefCell::new(None)),
            on_step_desktop: Rc::new(RefCell::new(None)),
            pdf_page_stepper: Rc::new(RefCell::new(None)),
        };

        overlay.wire_interactions(&close_btn);
        overlay
    }

    pub fn attach_dbus_handle(&self, handle: PreviewerDaemonHandle) {
        *self.dbus_handle.borrow_mut() = Some(handle);
    }

    pub fn set_on_before_open<F: Fn() + 'static>(&self, cb: F) {
        *self.on_before_open.borrow_mut() = Some(Box::new(cb));
    }

    pub fn set_on_step_desktop<F: Fn(i32, i32) -> Vec<PathBuf> + 'static>(&self, cb: F) {
        *self.on_step_desktop.borrow_mut() = Some(Box::new(cb));
    }

    pub fn is_open(&self) -> bool {
        self.is_open.get()
    }

    pub fn update_snapshot(&self, snapshot: &DesktopSnapshot) {
        self.update_appearance(&snapshot.appearance);
        self.update_effects(&snapshot.effects);
    }

    pub fn update_appearance(&self, appearance: &AppearanceInfo) {
        let is_android = neon_config::normalize_ui_style(&appearance.ui_style) == "android";
        self.set_ui_style(is_android);
    }

    pub fn set_ui_style(&self, is_android: bool) {
        if self.is_android.get() == is_android {
            return;
        }
        self.is_android.set(is_android);
        if is_android {
            self.window.add_css_class("ui-android");
            self.backdrop.add_css_class("ui-android");
            self.card.add_css_class("ui-android");
        } else {
            self.window.remove_css_class("ui-android");
            self.backdrop.remove_css_class("ui-android");
            self.card.remove_css_class("ui-android");
        }
    }

    pub fn update_effects(&self, effects: &EffectsInfo) {
        self.motion_enabled
            .set(effects.enabled && !effects.reduced_motion);
        self.speed_scale
            .set(effects.speed_scale.clamp(0.4, 2.5));
    }

    /// Handles incoming D-Bus `ShowFile` / `ShowFiles` requests from NEON Files.
    pub fn handle_dbus_show(&self, paths: Vec<PathBuf>, close_if_already_visible: bool) {
        if paths.is_empty() {
            return;
        }
        if self.is_open.get()
            && close_if_already_visible
            && *self.paths.borrow() == paths
        {
            self.close();
            return;
        }
        self.open_paths(paths, PreviewOrigin::Nautilus);
    }

    /// Opens Quick Look directly from Desktop selection or Desktop Context Menu.
    pub fn open_desktop(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.is_open.get()
            && self.origin.get() == PreviewOrigin::Desktop
            && *self.paths.borrow() == paths
        {
            self.close();
            return;
        }
        self.open_paths(paths, PreviewOrigin::Desktop);
    }

    pub fn open_paths(&self, paths: Vec<PathBuf>, origin: PreviewOrigin) {
        let valid: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
        if valid.is_empty() {
            return;
        }

        if let Some(cb) = self.on_before_open.borrow().as_ref() {
            cb();
        }

        *self.paths.borrow_mut() = valid;
        self.active_idx.set(0);
        self.origin.set(origin);

        let was_open = self.is_open.get();
        let anim_id = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(anim_id);
        self.is_open.set(true);
        if let Some(ref handle) = *self.dbus_handle.borrow() {
            handle.set_visible(true);
        }

        self.rebuild_multi_strip();
        self.render_active_file();

        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
        let (w, h) = clamped_card_size(self.is_expanded.get());
        if !was_open {
            let mut sp = self.size_spring.borrow_mut();
            sp.epoch = sp.epoch.wrapping_add(1);
            sp.animating = false;
            sp.last_frame_us = None;
            sp.w.snap(f64::from(w));
            sp.h.snap(f64::from(h));
        }
        self.card.set_size_request(w, h);

        self.backdrop.remove_css_class("ql-closing");
        self.card.remove_css_class("ql-closing");
        if !was_open {
            if self.motion_enabled.get() {
                self.backdrop.remove_css_class("ql-open");
                self.backdrop.add_css_class("ql-closed");
                self.card.remove_css_class("ql-open");
                self.card.add_css_class("ql-closed");
            } else {
                self.backdrop.remove_css_class("ql-closed");
                self.backdrop.add_css_class("ql-open");
                self.card.remove_css_class("ql-closed");
                self.card.add_css_class("ql-open");
            }
        }
        self.window.set_visible(true);
        self.window.present();

        if !was_open && self.motion_enabled.get() {
            let backdrop_c = self.backdrop.clone();
            let anim_gen_c = Rc::clone(&self.anim_gen);
            let wait_first_paint = Cell::new(true);
            self.card.add_tick_callback(move |card_w, _| {
                if anim_gen_c.get() != anim_id {
                    return glib::ControlFlow::Break;
                }
                if wait_first_paint.get() {
                    wait_first_paint.set(false);
                    return glib::ControlFlow::Continue;
                }
                backdrop_c.remove_css_class("ql-closed");
                backdrop_c.add_css_class("ql-open");
                card_w.remove_css_class("ql-closed");
                card_w.add_css_class("ql-open");
                glib::ControlFlow::Break
            });
        }
    }

    pub fn close(&self) {
        if !self.is_open.get() {
            return;
        }
        let anim_id = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(anim_id);
        {
            let mut sp = self.size_spring.borrow_mut();
            sp.epoch = sp.epoch.wrapping_add(1);
            sp.animating = false;
            sp.last_frame_us = None;
        }
        self.is_open.set(false);
        self.stop_active_media_and_bump_gen();
        if let Some(ref handle) = *self.dbus_handle.borrow() {
            handle.set_visible(false);
        }
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }

        if !self.motion_enabled.get() {
            self.backdrop.remove_css_class("ql-open");
            self.backdrop.remove_css_class("ql-closing");
            self.backdrop.add_css_class("ql-closed");
            self.card.remove_css_class("ql-open");
            self.card.remove_css_class("ql-closing");
            self.card.add_css_class("ql-closed");
            self.window.set_visible(false);
            self.clear_body();
            self.cleanup_temp_files();
            return;
        }

        self.backdrop.remove_css_class("ql-open");
        self.backdrop.remove_css_class("ql-closed");
        self.backdrop.add_css_class("ql-closing");
        self.card.remove_css_class("ql-open");
        self.card.remove_css_class("ql-closed");
        self.card.add_css_class("ql-closing");

        let win_c = self.window.clone();
        let backdrop_c = self.backdrop.clone();
        let card_c = self.card.clone();
        let anim_gen_c = Rc::clone(&self.anim_gen);
        let ql = self.clone();
        let ms = ((220.0 / self.speed_scale.get()).round() as u64).clamp(90, 420);
        glib::timeout_add_local_once(Duration::from_millis(ms), move || {
            if anim_gen_c.get() != anim_id {
                return;
            }
            win_c.set_visible(false);
            backdrop_c.remove_css_class("ql-closing");
            backdrop_c.add_css_class("ql-closed");
            card_c.remove_css_class("ql-closing");
            card_c.add_css_class("ql-closed");
            ql.clear_body();
            ql.cleanup_temp_files();
        });
    }

    pub fn close_immediate(&self) {
        let anim_id = self.anim_gen.get().wrapping_add(1);
        self.anim_gen.set(anim_id);
        {
            let mut sp = self.size_spring.borrow_mut();
            sp.epoch = sp.epoch.wrapping_add(1);
            sp.animating = false;
            sp.last_frame_us = None;
        }
        self.is_open.set(false);
        self.stop_active_media_and_bump_gen();
        if let Some(ref handle) = *self.dbus_handle.borrow() {
            handle.set_visible(false);
        }
        if gtk4_layer_shell::is_supported() {
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.backdrop.remove_css_class("ql-open");
        self.backdrop.remove_css_class("ql-closing");
        self.backdrop.add_css_class("ql-closed");
        self.card.remove_css_class("ql-open");
        self.card.remove_css_class("ql-closing");
        self.card.add_css_class("ql-closed");
        self.window.set_visible(false);
        self.clear_body();
        self.cleanup_temp_files();
    }

    fn cleanup_temp_files(&self) {
        let _ = fs::remove_dir_all(&self.temp_dir);
    }

    fn stop_active_media_and_bump_gen(&self) -> u64 {
        if let Some(media) = self.active_media.borrow_mut().take() {
            media.set_playing(false);
            media.clear();
        }
        self.render_gen.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn clear_body(&self) {
        *self.pdf_page_stepper.borrow_mut() = None;
        while let Some(child) = self.body_box.first_child() {
            self.body_box.remove(&child);
        }
    }

    fn wire_interactions(&self, close_btn: &Button) {
        // Click outside the Quick Look card closes Quick Look cleanly.
        {
            let click = GestureClick::new();
            let ql = self.clone();
            let card_c = self.card.clone();
            click.connect_pressed(move |_, _, x, y| {
                let Some(parent) = card_c.parent() else {
                    ql.close();
                    return;
                };
                let Some(b) = card_c.compute_bounds(&parent) else {
                    ql.close();
                    return;
                };
                let inside = x >= f64::from(b.x())
                    && x <= f64::from(b.x() + b.width())
                    && y >= f64::from(b.y())
                    && y <= f64::from(b.y() + b.height());
                if !inside {
                    ql.close();
                }
            });
            self.backdrop.add_controller(click);
        }

        {
            let ql = self.clone();
            close_btn.connect_clicked(move |_| ql.close());
        }
        {
            let ql = self.clone();
            self.prev_btn.connect_clicked(move |_| ql.step_item(-1, 0));
        }
        {
            let ql = self.clone();
            self.next_btn.connect_clicked(move |_| ql.step_item(1, 0));
        }
        {
            let ql = self.clone();
            self.expand_btn.connect_clicked(move |_| ql.toggle_expanded());
        }
        {
            let ql = self.clone();
            self.open_btn.connect_clicked(move |_| ql.open_current_with_default());
        }

        let key_ctrl = gtk4::EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let ql = self.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if !ql.is_open.get() {
                return glib::Propagation::Proceed;
            }
            match key {
                gdk::Key::Escape | gdk::Key::space => {
                    ql.close();
                    glib::Propagation::Stop
                }
                gdk::Key::Left => {
                    ql.step_item(-1, 0);
                    glib::Propagation::Stop
                }
                gdk::Key::Right => {
                    ql.step_item(1, 0);
                    glib::Propagation::Stop
                }
                gdk::Key::Up => {
                    ql.step_item(0, -1);
                    glib::Propagation::Stop
                }
                gdk::Key::Down => {
                    ql.step_item(0, 1);
                    glib::Propagation::Stop
                }
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    ql.open_current_with_default();
                    glib::Propagation::Stop
                }
                gdk::Key::p | gdk::Key::P | gdk::Key::k | gdk::Key::K => {
                    if let Some(ref media) = *ql.active_media.borrow() {
                        media.set_playing(!media.is_playing());
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                }
                gdk::Key::f | gdk::Key::F => {
                    ql.toggle_expanded();
                    glib::Propagation::Stop
                }
                gdk::Key::Page_Up => {
                    if let Some(ref stepper) = *ql.pdf_page_stepper.borrow()
                        && stepper(-1)
                    {
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                }
                gdk::Key::Page_Down => {
                    if let Some(ref stepper) = *ql.pdf_page_stepper.borrow()
                        && stepper(1)
                    {
                        return glib::Propagation::Stop;
                    }
                    glib::Propagation::Proceed
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.window.add_controller(key_ctrl);
    }

    fn toggle_expanded(&self) {
        let next = !self.is_expanded.get();
        self.is_expanded.set(next);
        self.expand_icon.set_kind(if next {
            QsIconKind::Collapse
        } else {
            QsIconKind::Expand
        });

        let (target_w, target_h) = clamped_card_size(next);
        if !self.motion_enabled.get() {
            let mut sp = self.size_spring.borrow_mut();
            sp.epoch = sp.epoch.wrapping_add(1);
            sp.animating = false;
            sp.last_frame_us = None;
            sp.w.snap(f64::from(target_w));
            sp.h.snap(f64::from(target_h));
            self.card.set_size_request(target_w, target_h);
            return;
        }

        let start_tick = {
            let mut sp = self.size_spring.borrow_mut();
            sp.w.set_target(f64::from(target_w));
            sp.h.set_target(f64::from(target_h));
            if sp.animating {
                None
            } else {
                sp.animating = true;
                sp.last_frame_us = None;
                sp.epoch = sp.epoch.wrapping_add(1);
                Some(sp.epoch)
            }
        };

        if let Some(epoch) = start_tick {
            let sp_ref = Rc::clone(&self.size_spring);
            let speed_ref = Rc::clone(&self.speed_scale);
            let open_ref = Rc::clone(&self.is_open);
            self.card.add_tick_callback(move |card_w, clock| {
                let mut sp = sp_ref.borrow_mut();
                if !open_ref.get() || sp.epoch != epoch {
                    sp.animating = false;
                    sp.last_frame_us = None;
                    return glib::ControlFlow::Break;
                }
                let now = clock.frame_time();
                let raw_dt = match sp.last_frame_us {
                    Some(prev) if now > prev => (now - prev) as f64 / 1_000_000.0,
                    _ => 1.0 / 60.0,
                };
                sp.last_frame_us = Some(now);
                let speed = speed_ref.get().clamp(0.4, 2.5);
                let dt = (raw_dt * speed).min(0.05);
                // Smooth damped M3 spatial spring for organic expand/collapse resizing
                let active_w = sp.w.step(dt, 0.78, 22.0, 0.35);
                let active_h = sp.h.step(dt, 0.78, 22.0, 0.35);
                let cur_w = sp.w.value.round().max(420.0) as i32;
                let cur_h = sp.h.value.round().max(320.0) as i32;
                card_w.set_size_request(cur_w, cur_h);
                if active_w || active_h {
                    glib::ControlFlow::Continue
                } else {
                    sp.animating = false;
                    sp.last_frame_us = None;
                    glib::ControlFlow::Break
                }
            });
        }
    }

    fn open_current_with_default(&self) {
        let path = self.paths.borrow().get(self.active_idx.get()).cloned();
        if let Some(p) = path {
            self.close();
            open_path(&p);
        }
    }

    fn step_item(&self, dx: i32, dy: i32) {
        let len = self.paths.borrow().len();
        if len > 1 {
            let step = if dx != 0 { dx } else { dy };
            let cur = self.active_idx.get() as isize;
            let next = (cur + step as isize).rem_euclid(len as isize) as usize;
            self.active_idx.set(next);
            self.highlight_multi_strip();
            self.render_active_file();
            return;
        }

        match self.origin.get() {
            PreviewOrigin::Nautilus => {
                if let Some(ref handle) = *self.dbus_handle.borrow() {
                    let dir = match (dx, dy) {
                        (-1, _) => GTK_DIR_LEFT,
                        (1, _) => GTK_DIR_RIGHT,
                        (_, -1) => GTK_DIR_UP,
                        _ => GTK_DIR_DOWN,
                    };
                    handle.emit_selection_event(dir);
                }
            }
            PreviewOrigin::Desktop => {
                if let Some(cb) = self.on_step_desktop.borrow().as_ref() {
                    let next_paths = cb(dx, dy);
                    if !next_paths.is_empty() {
                        *self.paths.borrow_mut() = next_paths;
                        self.active_idx.set(0);
                        self.rebuild_multi_strip();
                        self.render_active_file();
                    }
                }
            }
        }
    }

    fn rebuild_multi_strip(&self) {
        while let Some(child) = self.strip_box.first_child() {
            self.strip_box.remove(&child);
        }
        let paths = self.paths.borrow();
        if paths.len() <= 1 {
            self.strip_scroll.set_visible(false);
            self.counter_badge.set_visible(false);
            return;
        }
        self.strip_scroll.set_visible(true);
        self.counter_badge.set_visible(true);
        for (i, p) in paths.iter().enumerate() {
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string());
            let btn = Button::with_label(&name);
            btn.add_css_class("neon-quicklook-strip-chip");
            if i == self.active_idx.get() {
                btn.add_css_class("active");
            }
            let ql = self.clone();
            btn.connect_clicked(move |_| {
                ql.active_idx.set(i);
                ql.highlight_multi_strip();
                ql.render_active_file();
            });
            self.strip_box.append(&btn);
        }
        drop(paths);
        self.update_counter_badge();
    }

    fn highlight_multi_strip(&self) {
        let idx = self.active_idx.get();
        let mut cur = 0usize;
        let mut child = self.strip_box.first_child();
        while let Some(w) = child {
            if cur == idx {
                w.add_css_class("active");
            } else {
                w.remove_css_class("active");
            }
            cur += 1;
            child = w.next_sibling();
        }
        self.update_counter_badge();
    }

    fn update_counter_badge(&self) {
        let len = self.paths.borrow().len();
        if len > 1 {
            self.counter_badge
                .set_text(&format!("{} of {}", self.active_idx.get() + 1, len));
            self.counter_badge.set_visible(true);
        } else {
            self.counter_badge.set_visible(false);
        }
    }

    fn render_active_file(&self) {
        let gen_id = self.stop_active_media_and_bump_gen();
        self.clear_body();

        let Some(path) = self.paths.borrow().get(self.active_idx.get()).cloned() else {
            return;
        };

        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let meta = fs::metadata(&path).ok();
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let size_str = format_file_size(size_bytes);
        let kind = classify_preview_kind(&path);

        self.title_lbl.set_text(&file_name);
        self.kind_badge.set_text(kind_badge_label(kind));
        self.subtitle_lbl.set_text(&format!(
            "{}  ·  {}",
            kind_human_label(&path, kind),
            size_str
        ));

        match kind {
            PreviewKind::Image => self.render_image(&path, &size_str),
            PreviewKind::Video => self.render_video(&path, &file_name, &size_str, gen_id),
            PreviewKind::Audio => self.render_audio(&path, &file_name, &size_str, gen_id),
            PreviewKind::Pdf => self.render_pdf(&path, &size_str, gen_id),
            PreviewKind::Text => self.render_text(&path, size_bytes, &size_str),
            PreviewKind::Folder => self.render_folder(&path),
            PreviewKind::Archive => self.render_archive(&path, &size_str, gen_id),
            PreviewKind::Generic => self.render_generic(&path, &file_name, &size_str, meta.as_ref(), gen_id),
        }
    }

    fn render_image(&self, path: &Path, size_str: &str) {
        let frame = GtkBox::new(Orientation::Vertical, 6);
        frame.add_css_class("neon-quicklook-stage");
        frame.set_hexpand(true);
        frame.set_vexpand(true);
        frame.set_halign(Align::Fill);
        frame.set_valign(Align::Fill);

        if let Some((_, orig_w, orig_h)) = gdk_pixbuf::Pixbuf::file_info(path)
            && orig_w > 0
            && orig_h > 0
        {
            self.subtitle_lbl
                .set_text(&format!("{orig_w} × {orig_h}  ·  {size_str}"));
        }

        let is_animated_gif_or_webp = matches!(
            path.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("gif" | "webp")
        );

        let pic = if is_animated_gif_or_webp {
            let p = Picture::for_file(&gio::File::for_path(path));
            p
        } else if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(path, 1920, 1200, true) {
            let tex = gdk::Texture::for_pixbuf(&pb);
            Picture::for_paintable(&tex)
        } else {
            Picture::for_file(&gio::File::for_path(path))
        };
        pic.set_content_fit(ContentFit::Contain);
        pic.set_can_shrink(true);
        pic.set_hexpand(true);
        pic.set_vexpand(true);
        pic.add_css_class("neon-quicklook-picture");
        frame.append(&pic);
        self.body_box.append(&frame);
    }

    fn render_video(&self, path: &Path, file_name: &str, size_str: &str, gen_id: u64) {
        let container = GtkBox::new(Orientation::Vertical, 10);
        container.add_css_class("neon-quicklook-stage");
        container.set_hexpand(true);
        container.set_vexpand(true);

        let media = MediaFile::for_file(&gio::File::for_path(path));
        media.set_loop(false);
        media.set_playing(true);

        let video = Video::for_media_stream(Some(media.upcast_ref::<MediaStream>()));
        video.set_autoplay(true);
        video.set_hexpand(true);
        video.set_vexpand(true);
        video.add_css_class("neon-quicklook-video");
        container.append(&video);

        let fallback_box = GtkBox::new(Orientation::Vertical, 10);
        fallback_box.set_visible(false);
        fallback_box.set_valign(Align::Center);
        fallback_box.set_vexpand(true);
        container.append(&fallback_box);

        let transport = self.build_media_transport_bar(&media, gen_id);
        container.append(&transport);
        self.body_box.append(&container);

        *self.active_media.borrow_mut() = Some(media.clone());

        // Fallback gracefully if GStreamer lacks a codec for an exotic container.
        let fb_c = fallback_box.clone();
        let vid_c = video.clone();
        let tr_c = transport.clone();
        let path_c = path.to_path_buf();
        let name_c = file_name.to_string();
        let size_c = size_str.to_string();
        media.connect_notify_local(Some("error"), move |m, _| {
            if let Some(err) = m.error() {
                debug!(%err, path = %path_c.display(), "Video stream unavailable in GTK MediaFile");
                vid_c.set_visible(false);
                tr_c.set_visible(false);
                populate_media_error_fallback(&fb_c, &path_c, &name_c, &size_c, &err.to_string());
                fb_c.set_visible(true);
            }
        });

        self.spawn_media_probe(path.to_path_buf(), gen_id, false, {
            let sub_lbl = self.subtitle_lbl.clone();
            let size_owned = size_str.to_string();
            let render_gen = Arc::clone(&self.render_gen);
            move |meta| {
                if render_gen.load(Ordering::Acquire) != gen_id {
                    return;
                }
                let mut parts = Vec::new();
                if let Some(ref res) = meta.resolution {
                    parts.push(res.clone());
                }
                if let Some(ref codec) = meta.codec {
                    parts.push(codec.to_uppercase());
                }
                if let Some(dur) = meta.duration_secs {
                    parts.push(format_mmss(dur));
                }
                parts.push(size_owned.clone());
                sub_lbl.set_text(&parts.join("  ·  "));
            }
        });
    }

    fn render_audio(&self, path: &Path, file_name: &str, size_str: &str, gen_id: u64) {
        let stage = GtkBox::new(Orientation::Vertical, 14);
        stage.add_css_class("neon-quicklook-audio-stage");
        stage.set_hexpand(true);
        stage.set_vexpand(true);
        stage.set_valign(Align::Fill);

        let center = GtkBox::new(Orientation::Horizontal, 24);
        center.set_halign(Align::Center);
        center.set_valign(Align::Center);
        center.set_vexpand(true);
        center.set_margin_start(28);
        center.set_margin_end(28);

        let art_frame = GtkBox::new(Orientation::Vertical, 0);
        art_frame.add_css_class("neon-quicklook-album-art");
        art_frame.set_size_request(210, 210);
        art_frame.set_overflow(gtk4::Overflow::Hidden);
        art_frame.set_halign(Align::Center);
        art_frame.set_valign(Align::Center);

        let fallback_icon = Image::from_icon_name("audio-x-generic-symbolic");
        fallback_icon.set_pixel_size(84);
        fallback_icon.add_css_class("neon-quicklook-album-fallback");
        fallback_icon.set_vexpand(true);
        fallback_icon.set_valign(Align::Center);
        art_frame.append(&fallback_icon);

        let info_col = GtkBox::new(Orientation::Vertical, 6);
        info_col.set_valign(Align::Center);
        info_col.set_width_request(290);

        let track_title = Label::new(Some(
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| file_name.to_string())
                .as_str(),
        ));
        track_title.add_css_class("neon-quicklook-track-title");
        track_title.set_xalign(0.0);
        track_title.set_wrap(true);
        track_title.set_lines(2);
        track_title.set_ellipsize(pango::EllipsizeMode::End);

        let artist_lbl = Label::new(Some("Audio Track"));
        artist_lbl.add_css_class("neon-quicklook-track-artist");
        artist_lbl.set_xalign(0.0);
        artist_lbl.set_ellipsize(pango::EllipsizeMode::End);

        let album_lbl = Label::new(None);
        album_lbl.add_css_class("neon-quicklook-track-album");
        album_lbl.set_xalign(0.0);
        album_lbl.set_ellipsize(pango::EllipsizeMode::End);
        album_lbl.set_visible(false);

        let tech_lbl = Label::new(Some(size_str));
        tech_lbl.add_css_class("neon-quicklook-track-tech");
        tech_lbl.set_xalign(0.0);

        info_col.append(&track_title);
        info_col.append(&artist_lbl);
        info_col.append(&album_lbl);
        info_col.append(&tech_lbl);

        center.append(&art_frame);
        center.append(&info_col);
        stage.append(&center);

        let media = MediaFile::for_file(&gio::File::for_path(path));
        media.set_playing(true);
        *self.active_media.borrow_mut() = Some(media.clone());

        let transport = self.build_media_transport_bar(&media, gen_id);
        stage.append(&transport);
        self.body_box.append(&stage);

        let art_box_c = art_frame.clone();
        let sub_lbl_c = self.subtitle_lbl.clone();
        let size_owned = size_str.to_string();
        let render_gen = Arc::clone(&self.render_gen);
        self.spawn_media_probe(path.to_path_buf(), gen_id, true, move |meta| {
            if render_gen.load(Ordering::Acquire) != gen_id {
                return;
            }
            if let Some(ref t) = meta.title {
                track_title.set_text(t);
            }
            if let Some(ref a) = meta.artist {
                artist_lbl.set_text(a);
            }
            if let Some(ref alb) = meta.album {
                album_lbl.set_text(alb);
                album_lbl.set_visible(true);
            }
            let mut tech = Vec::new();
            if let Some(ref codec) = meta.codec {
                tech.push(codec.to_uppercase());
            }
            if let Some(ref sr) = meta.sample_rate {
                tech.push(sr.clone());
            }
            if let Some(br) = meta.bitrate_kbps {
                tech.push(format!("{br} kbps"));
            }
            if let Some(dur) = meta.duration_secs {
                tech.push(format_mmss(dur));
            }
            tech.push(size_owned.clone());
            let joined = tech.join("  ·  ");
            tech_lbl.set_text(&joined);
            sub_lbl_c.set_text(&joined);

            if let Some(ref art_path) = meta.cover_art_path
                && let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(art_path, 360, 360, true)
            {
                let tex = gdk::Texture::for_pixbuf(&pb);
                let pic = Picture::for_paintable(&tex);
                pic.set_content_fit(ContentFit::Cover);
                pic.set_size_request(210, 210);
                pic.add_css_class("neon-quicklook-album-pic");
                while let Some(ch) = art_box_c.first_child() {
                    art_box_c.remove(&ch);
                }
                art_box_c.append(&pic);
            }
        });
    }

    fn build_media_transport_bar(&self, media: &MediaFile, gen_id: u64) -> GtkBox {
        let bar = GtkBox::new(Orientation::Horizontal, 8);
        bar.add_css_class("neon-quicklook-transport");
        bar.set_valign(Align::Center);

        let (play_btn, play_icon) = build_circle_icon_btn(
            if media.is_playing() {
                QsIconKind::Pause
            } else {
                QsIconKind::Play
            },
            34,
            15,
            "neon-quicklook-transport-play",
            "Play / Pause",
        );

        let (back_btn, _) = build_circle_icon_btn(
            QsIconKind::SeekBack,
            26,
            13,
            "neon-quicklook-icon-btn",
            "Back 10s",
        );

        let (fwd_btn, _) = build_circle_icon_btn(
            QsIconKind::SeekForward,
            26,
            13,
            "neon-quicklook-icon-btn",
            "Forward 10s",
        );

        let time_lbl = Label::new(Some("0:00"));
        time_lbl.add_css_class("neon-quicklook-time");

        let scrub = Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.002);
        scrub.add_css_class("neon-quicklook-scrub");
        scrub.set_draw_value(false);
        scrub.set_hexpand(true);

        let dur_lbl = Label::new(Some("--:--"));
        dur_lbl.add_css_class("neon-quicklook-time");

        let (mute_btn, mute_icon) = build_circle_icon_btn(
            QsIconKind::SpeakerHigh,
            26,
            13,
            "neon-quicklook-icon-btn",
            "Mute / Unmute",
        );

        bar.append(&back_btn);
        bar.append(&play_btn);
        bar.append(&fwd_btn);
        bar.append(&time_lbl);
        bar.append(&scrub);
        bar.append(&dur_lbl);
        bar.append(&mute_btn);

        let syncing = Rc::new(Cell::new(false));
        {
            let m = media.clone();
            play_btn.connect_clicked(move |_| {
                m.set_playing(!m.is_playing());
            });
        }
        {
            let m = media.clone();
            let pb_ic = play_icon.clone();
            m.connect_notify_local(Some("playing"), move |st, _| {
                pb_ic.set_kind(if st.is_playing() {
                    QsIconKind::Pause
                } else {
                    QsIconKind::Play
                });
            });
        }
        {
            let m = media.clone();
            back_btn.connect_clicked(move |_| {
                let target = (m.timestamp() - 10_000_000).max(0);
                m.seek(target);
            });
        }
        {
            let m = media.clone();
            fwd_btn.connect_clicked(move |_| {
                let dur = m.duration();
                let target = m.timestamp() + 10_000_000;
                m.seek(if dur > 0 { target.min(dur) } else { target });
            });
        }
        {
            let m = media.clone();
            let mb_ic = mute_icon.clone();
            mute_btn.connect_clicked(move |_| {
                let next_muted = !m.is_muted();
                m.set_muted(next_muted);
                mb_ic.set_kind(if next_muted {
                    QsIconKind::SpeakerMuted
                } else {
                    QsIconKind::SpeakerHigh
                });
            });
        }
        {
            let m = media.clone();
            let sync_c = Rc::clone(&syncing);
            scrub.connect_value_changed(move |sc| {
                if sync_c.get() {
                    return;
                }
                let dur = m.duration();
                if dur > 0 {
                    let pos = ((dur as f64) * sc.value().clamp(0.0, 1.0)).round() as i64;
                    m.seek(pos);
                }
            });
        }

        let m_tick = media.clone();
        let sync_t = Rc::clone(&syncing);
        let render_gen = Arc::clone(&self.render_gen);
        let is_open = Rc::clone(&self.is_open);
        glib::timeout_add_local(Duration::from_millis(200), move || {
            if !is_open.get() || render_gen.load(Ordering::Acquire) != gen_id {
                return glib::ControlFlow::Break;
            }
            let pos_us = m_tick.timestamp().max(0);
            let dur_us = m_tick.duration().max(0);
            time_lbl.set_text(&format_mmss(pos_us as f64 / 1_000_000.0));
            if dur_us > 0 {
                dur_lbl.set_text(&format_mmss(dur_us as f64 / 1_000_000.0));
                let frac = (pos_us as f64 / dur_us as f64).clamp(0.0, 1.0);
                sync_t.set(true);
                scrub.set_value(frac);
                sync_t.set(false);
            }
            glib::ControlFlow::Continue
        });

        bar
    }

    fn spawn_media_probe<F: Fn(MediaProbeMeta) + 'static>(
        &self,
        path: PathBuf,
        gen_id: u64,
        extract_cover: bool,
        on_done: F,
    ) {
        let cover_out = if extract_cover {
            let _ = fs::create_dir_all(&self.temp_dir);
            Some(self.temp_dir.join(format!("cover-{gen_id}.png")))
        } else {
            None
        };
        let (tx, rx) = mpsc::channel::<AsyncPreviewResult>();
        let render_gen = Arc::clone(&self.render_gen);
        thread::spawn(move || {
            if render_gen.load(Ordering::Acquire) != gen_id {
                return;
            }
            let mut meta = probe_media_with_ffprobe(&path);
            if let Some(ref out_png) = cover_out
                && render_gen.load(Ordering::Acquire) == gen_id
            {
                let status = Command::new("ffmpeg")
                    .args(["-y", "-v", "quiet", "-i"])
                    .arg(&path)
                    .args(["-an", "-vcodec", "png", "-frames:v", "1"])
                    .arg(out_png)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                if status.is_ok_and(|s| s.success()) && out_png.exists() {
                    meta.cover_art_path = Some(out_png.clone());
                }
            }
            let _ = tx.send(AsyncPreviewResult::MediaProbe { gen_id, meta });
        });

        let render_gen_ui = Arc::clone(&self.render_gen);
        let is_open = Rc::clone(&self.is_open);
        glib::timeout_add_local(Duration::from_millis(40), move || {
            if !is_open.get() || render_gen_ui.load(Ordering::Acquire) != gen_id {
                return glib::ControlFlow::Break;
            }
            if let Ok(AsyncPreviewResult::MediaProbe { gen_id: g, meta }) = rx.try_recv() {
                if g == render_gen_ui.load(Ordering::Acquire) {
                    on_done(meta);
                }
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    fn render_pdf(&self, path: &Path, size_str: &str, gen_id: u64) {
        let container = GtkBox::new(Orientation::Vertical, 0);
        container.add_css_class("neon-quicklook-stage");
        container.set_hexpand(true);
        container.set_vexpand(true);

        let nav_bar = GtkBox::new(Orientation::Horizontal, 8);
        nav_bar.add_css_class("neon-quicklook-pdf-bar");
        nav_bar.set_halign(Align::Center);
        nav_bar.set_margin_top(8);
        nav_bar.set_margin_bottom(6);

        let (prev_pg, _) = build_circle_icon_btn(
            QsIconKind::ChevronLeft,
            26,
            13,
            "neon-quicklook-icon-btn",
            "Previous page",
        );
        let page_lbl = Label::new(Some("Rendering PDF…"));
        page_lbl.add_css_class("neon-quicklook-time");
        page_lbl.set_margin_start(4);
        page_lbl.set_margin_end(4);
        let (next_pg, _) = build_circle_icon_btn(
            QsIconKind::ChevronRight,
            26,
            13,
            "neon-quicklook-icon-btn",
            "Next page",
        );
        prev_pg.set_sensitive(false);
        next_pg.set_sensitive(false);

        nav_bar.append(&prev_pg);
        nav_bar.append(&page_lbl);
        nav_bar.append(&next_pg);
        container.append(&nav_bar);

        let scroller = ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .build();
        scroller.set_hexpand(true);
        scroller.set_vexpand(true);
        scroller.add_css_class("neon-quicklook-scroll");

        let pic = Picture::new();
        pic.set_content_fit(ContentFit::Contain);
        pic.set_can_shrink(true);
        pic.set_hexpand(true);
        pic.set_vexpand(true);
        pic.set_margin_start(14);
        pic.set_margin_end(14);
        pic.set_margin_bottom(12);
        scroller.set_child(Some(&pic));
        container.append(&scroller);
        self.body_box.append(&container);

        let cur_page = Rc::new(Cell::new(1u32));
        let total_pages = Rc::new(Cell::new(1u32));

        let load_pdf_page = {
            let temp_dir = self.temp_dir.clone();
            let path_c = path.to_path_buf();
            let pic_c = pic.clone();
            let page_lbl_c = page_lbl.clone();
            let prev_c = prev_pg.clone();
            let next_c = next_pg.clone();
            let render_gen = Arc::clone(&self.render_gen);
            let is_open = Rc::clone(&self.is_open);
            move |page: u32, total: u32| {
                page_lbl_c.set_text(&format!("Page {page} of {}  ·  Loading…", total.max(1)));
                prev_c.set_sensitive(false);
                next_c.set_sensitive(false);
                let td = temp_dir.clone();
                let p = path_c.clone();
                let rg = Arc::clone(&render_gen);
                let (tx, rx) = mpsc::channel::<AsyncPreviewResult>();
                thread::spawn(move || {
                    if rg.load(Ordering::Acquire) != gen_id {
                        return;
                    }
                    let png = render_pdf_page_png(&p, &td, gen_id, page);
                    let _ = tx.send(AsyncPreviewResult::PdfPage {
                        page_num: page,
                        total_pages: total,
                        page_png: png,
                    });
                });
                let pic_ui = pic_c.clone();
                let lbl_ui = page_lbl_c.clone();
                let p_ui = prev_c.clone();
                let n_ui = next_c.clone();
                let rg_ui = Arc::clone(&render_gen);
                let open_ui = Rc::clone(&is_open);
                glib::timeout_add_local(Duration::from_millis(35), move || {
                    if !open_ui.get() || rg_ui.load(Ordering::Acquire) != gen_id {
                        return glib::ControlFlow::Break;
                    }
                    if let Ok(AsyncPreviewResult::PdfPage {
                        page_num,
                        total_pages,
                        page_png,
                        ..
                    }) = rx.try_recv()
                    {
                        if let Some(ref png_path) = page_png
                            && let Ok(pb) =
                                gdk_pixbuf::Pixbuf::from_file_at_scale(png_path, 1400, 1800, true)
                        {
                            pic_ui.set_paintable(Some(&gdk::Texture::for_pixbuf(&pb)));
                        }
                        lbl_ui.set_text(&format!("Page {page_num} of {total_pages}"));
                        p_ui.set_sensitive(page_num > 1);
                        n_ui.set_sensitive(page_num < total_pages);
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                });
            }
        };

        {
            let cur_c = Rc::clone(&cur_page);
            let tot_c = Rc::clone(&total_pages);
            let loader = load_pdf_page.clone();
            prev_pg.connect_clicked(move |_| {
                let cur = cur_c.get();
                if cur > 1 {
                    let next = cur - 1;
                    cur_c.set(next);
                    loader(next, tot_c.get());
                }
            });
        }
        {
            let cur_c = Rc::clone(&cur_page);
            let tot_c = Rc::clone(&total_pages);
            let loader = load_pdf_page.clone();
            next_pg.connect_clicked(move |_| {
                let cur = cur_c.get();
                let tot = tot_c.get();
                if cur < tot {
                    let next = cur + 1;
                    cur_c.set(next);
                    loader(next, tot);
                }
            });
        }

        {
            let cur_c = Rc::clone(&cur_page);
            let tot_c = Rc::clone(&total_pages);
            let loader = load_pdf_page;
            *self.pdf_page_stepper.borrow_mut() = Some(Box::new(move |delta| {
                let cur = cur_c.get();
                let tot = tot_c.get();
                if delta < 0 && cur > 1 {
                    let next = cur - 1;
                    cur_c.set(next);
                    loader(next, tot);
                    return true;
                }
                if delta > 0 && cur < tot {
                    let next = cur + 1;
                    cur_c.set(next);
                    loader(next, tot);
                    return true;
                }
                false
            }));
        }

        // Initial background PDF metadata + Page 1 render
        let (tx, rx) = mpsc::channel::<AsyncPreviewResult>();
        let path_bg = path.to_path_buf();
        let td_bg = self.temp_dir.clone();
        let rg_bg = Arc::clone(&self.render_gen);
        thread::spawn(move || {
            if rg_bg.load(Ordering::Acquire) != gen_id {
                return;
            }
            let meta = probe_pdf_info(&path_bg);
            let page_png = render_pdf_page_png(&path_bg, &td_bg, gen_id, 1);
            let _ = tx.send(AsyncPreviewResult::PdfReady {
                meta,
                page_num: 1,
                page_png,
            });
        });

        let rg_ui = Arc::clone(&self.render_gen);
        let open_ui = Rc::clone(&self.is_open);
        let sub_ui = self.subtitle_lbl.clone();
        let size_owned = size_str.to_string();
        let tot_ui = Rc::clone(&total_pages);
        glib::timeout_add_local(Duration::from_millis(40), move || {
            if !open_ui.get() || rg_ui.load(Ordering::Acquire) != gen_id {
                return glib::ControlFlow::Break;
            }
            if let Ok(AsyncPreviewResult::PdfReady {
                meta,
                page_num,
                page_png,
                ..
            }) = rx.try_recv()
            {
                let pages = meta.pages.max(1);
                tot_ui.set(pages);
                let mut sub_parts = vec![format!("PDF Document · {pages} pages")];
                if let Some(ref author) = meta.author {
                    sub_parts.push(author.clone());
                }
                sub_parts.push(size_owned.clone());
                sub_ui.set_text(&sub_parts.join("  ·  "));
                page_lbl.set_text(&format!("Page {page_num} of {pages}"));
                prev_pg.set_sensitive(page_num > 1);
                next_pg.set_sensitive(page_num < pages);
                if let Some(ref png) = page_png
                    && let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(png, 1400, 1800, true)
                {
                    pic.set_paintable(Some(&gdk::Texture::for_pixbuf(&pb)));
                } else {
                    page_lbl.set_text("Unable to render PDF preview");
                }
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    fn render_text(&self, path: &Path, size_bytes: u64, size_str: &str) {
        let (text, line_count, truncated) = read_text_preview_full(path);
        let trunc_note = if truncated { " · first 256 KB" } else { "" };
        self.subtitle_lbl.set_text(&format!(
            "{}  ·  {line_count} lines{trunc_note}  ·  {size_str}",
            kind_human_label(path, PreviewKind::Text)
        ));

        let box_wrap = GtkBox::new(Orientation::Vertical, 6);
        box_wrap.add_css_class("neon-quicklook-stage");
        box_wrap.set_hexpand(true);
        box_wrap.set_vexpand(true);

        if size_bytes == 0 {
            let empty = Label::new(Some("Empty file (0 bytes)"));
            empty.add_css_class("neon-quicklook-empty");
            empty.set_vexpand(true);
            box_wrap.append(&empty);
            self.body_box.append(&box_wrap);
            return;
        }

        let scroller = ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .build();
        scroller.add_css_class("neon-quicklook-scroll");
        scroller.set_hexpand(true);
        scroller.set_vexpand(true);

        let buf = TextBuffer::new(None);
        buf.set_text(&text);
        let tv = TextView::with_buffer(&buf);
        tv.set_editable(false);
        tv.set_cursor_visible(false);
        tv.set_monospace(true);
        tv.set_wrap_mode(WrapMode::WordChar);
        tv.set_left_margin(16);
        tv.set_right_margin(16);
        tv.set_top_margin(12);
        tv.set_bottom_margin(12);
        tv.add_css_class("neon-quicklook-textview");

        scroller.set_child(Some(&tv));
        box_wrap.append(&scroller);
        self.body_box.append(&box_wrap);
    }

    fn render_folder(&self, path: &Path) {
        let wrap = GtkBox::new(Orientation::Vertical, 10);
        wrap.add_css_class("neon-quicklook-stage");
        wrap.set_hexpand(true);
        wrap.set_vexpand(true);
        wrap.set_margin_start(18);
        wrap.set_margin_end(18);
        wrap.set_margin_top(14);
        wrap.set_margin_bottom(14);

        let mut items: Vec<(bool, String, u64)> = Vec::new();
        if let Ok(rd) = fs::read_dir(path) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let meta = fs::metadata(ent.path()).ok();
                let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
                let sz = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                items.push((is_dir, name, sz));
            }
        }
        items.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });
        let total = items.len();
        self.subtitle_lbl.set_text(&format!(
            "Folder  ·  {total} {}",
            if total == 1 { "item" } else { "items" }
        ));

        let head = GtkBox::new(Orientation::Horizontal, 14);
        head.set_halign(Align::Start);
        let icon = load_gio_icon(&icon_for_path(path), 54);
        let title_col = GtkBox::new(Orientation::Vertical, 2);
        let lbl = Label::new(Some(&format!("{total} visible items")));
        lbl.add_css_class("neon-quicklook-track-title");
        lbl.set_xalign(0.0);
        let p_lbl = Label::new(Some(&path.display().to_string()));
        p_lbl.add_css_class("neon-quicklook-sub");
        p_lbl.set_xalign(0.0);
        p_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
        title_col.append(&lbl);
        title_col.append(&p_lbl);
        head.append(&icon);
        head.append(&title_col);
        wrap.append(&head);

        let list = GtkBox::new(Orientation::Vertical, 4);
        list.add_css_class("neon-quicklook-list");
        for (is_dir, name, sz) in items.into_iter().take(MAX_DIR_ITEMS) {
            let row = GtkBox::new(Orientation::Horizontal, 10);
            row.add_css_class("neon-quicklook-list-row");
            let r_icon = Image::from_icon_name(if is_dir {
                "folder-symbolic"
            } else {
                "text-x-generic-symbolic"
            });
            r_icon.set_pixel_size(16);
            let r_name = Label::new(Some(&name));
            r_name.set_hexpand(true);
            r_name.set_xalign(0.0);
            r_name.set_ellipsize(pango::EllipsizeMode::End);
            r_name.add_css_class("neon-quicklook-list-name");
            let r_meta = Label::new(Some(&if is_dir {
                "Folder".to_string()
            } else {
                format_file_size(sz)
            }));
            r_meta.add_css_class("neon-quicklook-list-meta");
            row.append(&r_icon);
            row.append(&r_name);
            row.append(&r_meta);
            list.append(&row);
        }

        let scroller = ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .build();
        scroller.add_css_class("neon-quicklook-scroll");
        scroller.set_vexpand(true);
        scroller.set_child(Some(&list));
        wrap.append(&scroller);
        self.body_box.append(&wrap);
    }

    fn render_archive(&self, path: &Path, size_str: &str, gen_id: u64) {
        let wrap = GtkBox::new(Orientation::Vertical, 10);
        wrap.add_css_class("neon-quicklook-stage");
        wrap.set_hexpand(true);
        wrap.set_vexpand(true);
        wrap.set_margin_start(18);
        wrap.set_margin_end(18);
        wrap.set_margin_top(14);
        wrap.set_margin_bottom(14);

        let status = Label::new(Some("Inspecting archive contents…"));
        status.add_css_class("neon-quicklook-sub");
        status.set_xalign(0.0);
        wrap.append(&status);

        let list = GtkBox::new(Orientation::Vertical, 4);
        list.add_css_class("neon-quicklook-list");
        let scroller = ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .build();
        scroller.add_css_class("neon-quicklook-scroll");
        scroller.set_vexpand(true);
        scroller.set_child(Some(&list));
        wrap.append(&scroller);
        self.body_box.append(&wrap);

        let (tx, rx) = mpsc::channel::<AsyncPreviewResult>();
        let path_bg = path.to_path_buf();
        let rg_bg = Arc::clone(&self.render_gen);
        thread::spawn(move || {
            if rg_bg.load(Ordering::Acquire) != gen_id {
                return;
            }
            let (entries, total_count) = list_archive_entries(&path_bg);
            let _ = tx.send(AsyncPreviewResult::ArchiveList {
                entries,
                total_count,
            });
        });

        let rg_ui = Arc::clone(&self.render_gen);
        let open_ui = Rc::clone(&self.is_open);
        let sub_ui = self.subtitle_lbl.clone();
        let size_owned = size_str.to_string();
        glib::timeout_add_local(Duration::from_millis(40), move || {
            if !open_ui.get() || rg_ui.load(Ordering::Acquire) != gen_id {
                return glib::ControlFlow::Break;
            }
            if let Ok(AsyncPreviewResult::ArchiveList {
                entries,
                total_count,
                ..
            }) = rx.try_recv()
            {
                sub_ui.set_text(&format!("Archive  ·  {total_count} entries  ·  {size_owned}"));
                if entries.is_empty() {
                    status.set_text("Empty or unreadable archive");
                } else {
                    status.set_text(&format!(
                        "Showing {} of {total_count} entries:",
                        entries.len()
                    ));
                    for item in entries {
                        let is_dir = item.ends_with('/');
                        let row = GtkBox::new(Orientation::Horizontal, 8);
                        row.add_css_class("neon-quicklook-list-row");
                        let ic = Image::from_icon_name(if is_dir {
                            "folder-symbolic"
                        } else {
                            "text-x-generic-symbolic"
                        });
                        ic.set_pixel_size(15);
                        let lbl = Label::new(Some(&item));
                        lbl.set_xalign(0.0);
                        lbl.set_ellipsize(pango::EllipsizeMode::Middle);
                        lbl.add_css_class("neon-quicklook-list-name");
                        row.append(&ic);
                        row.append(&lbl);
                        list.append(&row);
                    }
                }
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }

    fn render_generic(
        &self,
        path: &Path,
        file_name: &str,
        size_str: &str,
        meta: Option<&fs::Metadata>,
        gen_id: u64,
    ) {
        let wrap = GtkBox::new(Orientation::Vertical, 12);
        wrap.add_css_class("neon-quicklook-stage");
        wrap.set_hexpand(true);
        wrap.set_vexpand(true);
        wrap.set_valign(Align::Center);
        wrap.set_halign(Align::Center);

        let icon = load_gio_icon(&icon_for_path(path), 88);
        icon.set_halign(Align::Center);
        wrap.append(&icon);

        let title = Label::new(Some(file_name));
        title.add_css_class("neon-quicklook-track-title");
        title.set_halign(Align::Center);
        wrap.append(&title);

        let mime = guess_mime_type(path);
        let desc_lbl = Label::new(Some(&mime));
        desc_lbl.add_css_class("neon-quicklook-sub");
        desc_lbl.set_wrap(true);
        desc_lbl.set_justify(gtk4::Justification::Center);
        desc_lbl.set_halign(Align::Center);
        wrap.append(&desc_lbl);

        let card = GtkBox::new(Orientation::Vertical, 5);
        card.add_css_class("neon-quicklook-meta-card");
        card.set_width_request(380);
        append_meta_kv(&card, "Size", size_str);
        append_meta_kv(&card, "Type", &mime);
        if let Some(m) = meta
            && let Ok(mod_time) = m.modified()
            && let Ok(dur) = mod_time.duration_since(UNIX_EPOCH)
        {
            let secs = dur.as_secs();
            append_meta_kv(&card, "Modified", &format_unix_relative(secs));
        }
        append_meta_kv(&card, "Location", &path.display().to_string());
        wrap.append(&card);

        let action_btn = Button::with_label("Open with Default Application");
        action_btn.add_css_class("neon-quicklook-primary-btn");
        action_btn.set_halign(Align::Center);
        let p_c = path.to_path_buf();
        let ql_c = self.clone();
        action_btn.connect_clicked(move |_| {
            ql_c.close();
            open_path(&p_c);
        });
        wrap.append(&action_btn);
        self.body_box.append(&wrap);

        // Background `file -b` inspection for binary specifics (e.g. ELF executable, disk image)
        let (tx, rx) = mpsc::channel::<AsyncPreviewResult>();
        let path_bg = path.to_path_buf();
        let rg_bg = Arc::clone(&self.render_gen);
        thread::spawn(move || {
            if rg_bg.load(Ordering::Acquire) != gen_id {
                return;
            }
            let desc = Command::new("file")
                .args(["-b"])
                .arg(&path_bg)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            let _ = tx.send(AsyncPreviewResult::GenericInfo {
                description: desc,
            });
        });

        let rg_ui = Arc::clone(&self.render_gen);
        let open_ui = Rc::clone(&self.is_open);
        glib::timeout_add_local(Duration::from_millis(40), move || {
            if !open_ui.get() || rg_ui.load(Ordering::Acquire) != gen_id {
                return glib::ControlFlow::Break;
            }
            if let Ok(AsyncPreviewResult::GenericInfo { description, .. }) = rx.try_recv() {
                if !description.is_empty() {
                    desc_lbl.set_text(&description);
                }
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
}

fn build_circle_icon_btn(
    kind: QsIconKind,
    btn_size: i32,
    icon_size: i32,
    css_class: &str,
    tooltip: &str,
) -> (Button, QsVectorIcon) {
    let btn = Button::new();
    btn.add_css_class(css_class);
    btn.set_size_request(btn_size, btn_size);
    btn.set_hexpand(false);
    btn.set_vexpand(false);
    btn.set_halign(Align::Center);
    btn.set_valign(Align::Center);
    btn.set_tooltip_text(Some(tooltip));
    let ic = QsVectorIcon::new(kind, icon_size);
    ic.widget().set_hexpand(true);
    ic.widget().set_vexpand(true);
    btn.set_child(Some(ic.widget()));
    (btn, ic)
}

fn clamped_card_size(expanded: bool) -> (i32, i32) {
    let (mon_w, mon_h) = gdk::Display::default()
        .and_then(|d| d.monitors().item(0))
        .and_then(|obj| obj.downcast::<gdk::Monitor>().ok())
        .map(|m| {
            let g = m.geometry();
            (g.width().max(640), g.height().max(480))
        })
        .unwrap_or((1280, 800));
    if expanded {
        (
            EXPANDED_CARD_W.min(mon_w - 48).max(600),
            EXPANDED_CARD_H.min(mon_h - 68).max(420),
        )
    } else {
        (
            COMPACT_CARD_W.min(mon_w - 72).max(480),
            COMPACT_CARD_H.min(mon_h - 96).max(360),
        )
    }
}

fn populate_media_error_fallback(
    box_ref: &GtkBox,
    path: &Path,
    file_name: &str,
    size_str: &str,
    err_msg: &str,
) {
    while let Some(c) = box_ref.first_child() {
        box_ref.remove(&c);
    }
    let icon = load_gio_icon(&icon_for_path(path), 72);
    let lbl = Label::new(Some(file_name));
    lbl.add_css_class("neon-quicklook-track-title");
    let sub = Label::new(Some(&format!("Preview unavailable ({size_str}): {err_msg}")));
    sub.add_css_class("neon-quicklook-sub");
    sub.set_wrap(true);
    sub.set_justify(gtk4::Justification::Center);
    box_ref.append(&icon);
    box_ref.append(&lbl);
    box_ref.append(&sub);
}

fn load_gio_icon(icon_spec: &str, size: i32) -> Image {
    let display = gdk::Display::default();
    if let Some(ref disp) = display {
        let theme = IconTheme::for_display(disp);
        for candidate in [icon_spec, "text-x-generic"] {
            if theme.has_icon(candidate) {
                let paint = theme.lookup_icon(
                    candidate,
                    &[],
                    size,
                    1,
                    gtk4::TextDirection::Ltr,
                    IconLookupFlags::empty(),
                );
                let img = Image::from_paintable(Some(&paint));
                img.set_pixel_size(size);
                return img;
            }
        }
    }
    let img = Image::from_icon_name(icon_spec);
    img.set_pixel_size(size);
    img
}

fn append_meta_kv(card: &GtkBox, key: &str, val: &str) {
    let row = GtkBox::new(Orientation::Horizontal, 10);
    let k = Label::new(Some(key));
    k.add_css_class("neon-quicklook-meta-key");
    k.set_width_request(74);
    k.set_xalign(0.0);
    let v = Label::new(Some(val));
    v.add_css_class("neon-quicklook-meta-val");
    v.set_hexpand(true);
    v.set_xalign(0.0);
    v.set_ellipsize(pango::EllipsizeMode::Middle);
    row.append(&k);
    row.append(&v);
    card.append(&row);
}

/// Determines the Quick Look preview renderer for `path` (extension + UTF-8 sniff fallback).
pub fn classify_preview_kind(path: &Path) -> PreviewKind {
    if path.is_dir() {
        return PreviewKind::Folder;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let name_lower = path
        .file_name()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if name_lower.ends_with(".tar.gz")
        || name_lower.ends_with(".tar.xz")
        || name_lower.ends_with(".tar.bz2")
        || name_lower.ends_with(".tar.zst")
    {
        return PreviewKind::Archive;
    }

    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tiff" | "tif" | "svg"
        | "avif" => PreviewKind::Image,
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "flv" | "mts" | "m2ts" | "wmv"
        | "ogv" | "3gp" | "mpg" | "mpeg" => PreviewKind::Video,
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" | "wma" | "aiff" | "alac"
        | "ape" | "wv" | "m4b" | "mka" => PreviewKind::Audio,
        "pdf" => PreviewKind::Pdf,
        "zip" | "tar" | "gz" | "tgz" | "xz" | "txz" | "bz2" | "tbz2" | "zst" | "tzst" | "7z"
        | "rar" => PreviewKind::Archive,
        "txt" | "md" | "markdown" | "rst" | "log" | "csv" | "tsv" | "json" | "json5" | "toml"
        | "yaml" | "yml" | "xml" | "html" | "htm" | "css" | "scss" | "less" | "js" | "mjs"
        | "cjs" | "jsx" | "ts" | "tsx" | "rs" | "c" | "h" | "cpp" | "cc" | "hpp" | "hh" | "py"
        | "pyi" | "sh" | "bash" | "zsh" | "fish" | "sql" | "go" | "java" | "kt" | "swift"
        | "dart" | "lua" | "rb" | "php" | "pl" | "r" | "conf" | "ini" | "cfg" | "env"
        | "desktop" | "service" | "blp" | "ui" | "lock" | "gitignore" | "cmake" => PreviewKind::Text,
        _ => {
            if matches!(
                name_lower.as_str(),
                "makefile" | "dockerfile" | "readme" | "license" | "justfile" | "changelog"
            ) || looks_like_utf8_text(path)
            {
                PreviewKind::Text
            } else {
                PreviewKind::Generic
            }
        }
    }
}

fn looks_like_utf8_text(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 4096];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    if n == 0 || buf[..n].contains(&0) {
        return false;
    }
    std::str::from_utf8(&buf[..n]).is_ok()
}

fn read_text_preview_full(path: &Path) -> (String, usize, bool) {
    let Ok(mut f) = fs::File::open(path) else {
        return (String::new(), 0, false);
    };
    let mut buf = vec![0u8; MAX_TEXT_PREVIEW_BYTES + 1];
    let Ok(mut n) = f.read(&mut buf) else {
        return (String::new(), 0, false);
    };
    let truncated = n > MAX_TEXT_PREVIEW_BYTES;
    if truncated {
        n = MAX_TEXT_PREVIEW_BYTES;
    }
    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
    let lines = text.lines().count();
    (text, lines, truncated)
}

fn kind_badge_label(kind: PreviewKind) -> &'static str {
    match kind {
        PreviewKind::Folder => "FOLDER",
        PreviewKind::Image => "IMAGE",
        PreviewKind::Video => "VIDEO",
        PreviewKind::Audio => "AUDIO",
        PreviewKind::Pdf => "PDF",
        PreviewKind::Text => "TEXT",
        PreviewKind::Archive => "ARCHIVE",
        PreviewKind::Generic => "FILE",
    }
}

fn kind_human_label(path: &Path, kind: PreviewKind) -> String {
    match kind {
        PreviewKind::Folder => "Folder".into(),
        PreviewKind::Image => "Image".into(),
        PreviewKind::Video => "Video".into(),
        PreviewKind::Audio => "Audio".into(),
        PreviewKind::Pdf => "PDF Document".into(),
        PreviewKind::Text => match path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("rs") => "Rust Source",
            Some("py") => "Python Script",
            Some("js" | "mjs" | "cjs") => "JavaScript",
            Some("ts" | "tsx") => "TypeScript",
            Some("md" | "markdown") => "Markdown",
            Some("json" | "json5") => "JSON",
            Some("toml") => "TOML Config",
            Some("yaml" | "yml") => "YAML",
            Some("c" | "h") => "C Source",
            Some("cpp" | "hpp" | "cc") => "C++ Source",
            _ => "Plain Text",
        }
        .into(),
        PreviewKind::Archive => "Archive".into(),
        PreviewKind::Generic => guess_mime_type(path),
    }
}

fn format_file_size(bytes: u64) -> String {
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

fn format_mmss(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let hrs = total / 3600;
    let mins = (total % 3600) / 60;
    let rem = total % 60;
    if hrs > 0 {
        format!("{hrs}:{mins:02}:{rem:02}")
    } else {
        format!("{mins}:{rem:02}")
    }
}

fn format_unix_relative(modified_secs: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(modified_secs);
    let diff = now.saturating_sub(modified_secs);
    if diff < 60 {
        "Just now".into()
    } else if diff < 3600 {
        format!("{} min ago", diff / 60)
    } else if diff < 86_400 {
        format!("{} hours ago", diff / 3600)
    } else {
        format!("{} days ago", diff / 86_400)
    }
}

fn probe_media_with_ffprobe(path: &Path) -> MediaProbeMeta {
    let mut meta = MediaProbeMeta::default();
    let Ok(out) = Command::new("ffprobe")
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
    else {
        return meta;
    };
    if !out.status.success() {
        return meta;
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return meta;
    };
    if let Some(fmt) = val.get("format") {
        if let Some(dur) = fmt
            .get("duration")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<f64>().ok())
        {
            meta.duration_secs = Some(dur);
        }
        if let Some(br) = fmt
            .get("bit_rate")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<u64>().ok())
        {
            meta.bitrate_kbps = Some(br / 1000);
        }
        if let Some(tags) = fmt.get("tags").and_then(|t| t.as_object()) {
            let tag_str = |keys: &[&str]| -> Option<String> {
                for (k, v) in tags {
                    if keys.iter().any(|cand| k.eq_ignore_ascii_case(cand))
                        && let Some(s) = v.as_str()
                    {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            return Some(trimmed.to_string());
                        }
                    }
                }
                None
            };
            meta.title = tag_str(&["title"]);
            meta.artist = tag_str(&["artist", "album_artist", "composer"]);
            meta.album = tag_str(&["album"]);
        }
    }
    if let Some(streams) = val.get("streams").and_then(|s| s.as_array()) {
        for s in streams {
            let stype = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("");
            if stype == "video"
                && s.get("disposition")
                    .and_then(|d| d.get("attached_pic"))
                    .and_then(|v| v.as_i64())
                    != Some(1)
            {
                if meta.codec.is_none() {
                    meta.codec = s
                        .get("codec_name")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                }
                if meta.resolution.is_none()
                    && let (Some(w), Some(h)) = (
                        s.get("width").and_then(|v| v.as_u64()),
                        s.get("height").and_then(|v| v.as_u64()),
                    )
                {
                    meta.resolution = Some(format!("{w} × {h}"));
                }
            } else if stype == "audio" {
                if meta.codec.is_none() {
                    meta.codec = s
                        .get("codec_name")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                }
                if meta.sample_rate.is_none()
                    && let Some(sr) = s
                        .get("sample_rate")
                        .and_then(|v| v.as_str())
                        .and_then(|n| n.parse::<f64>().ok())
                {
                    meta.sample_rate = Some(format!("{:.1} kHz", sr / 1000.0));
                }
            }
        }
    }
    meta
}

/// Parses `pdfinfo` stdout into page count and optional title/author metadata.
fn parse_pdfinfo(stdout: &str) -> PdfProbeMeta {
    let mut meta = PdfProbeMeta::default();
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "Pages" => meta.pages = val.parse::<u32>().unwrap_or(0),
                "Title" if !val.is_empty() => meta.title = Some(val.to_string()),
                "Author" if !val.is_empty() => meta.author = Some(val.to_string()),
                _ => {}
            }
        }
    }
    meta
}

fn probe_pdf_info(path: &Path) -> PdfProbeMeta {
    let Ok(out) = Command::new("pdfinfo").arg(path).output() else {
        return PdfProbeMeta::default();
    };
    if !out.status.success() {
        return PdfProbeMeta::default();
    }
    parse_pdfinfo(&String::from_utf8_lossy(&out.stdout))
}

fn render_pdf_page_png(path: &Path, temp_dir: &Path, gen_id: u64, page: u32) -> Option<PathBuf> {
    fs::create_dir_all(temp_dir).ok()?;
    let prefix = temp_dir.join(format!("pdf-{gen_id}-p{page}"));
    let page_s = page.to_string();
    let status = Command::new("pdftoppm")
        .args(["-png", "-r", "144", "-f", &page_s, "-l", &page_s, "-singlefile"])
        .arg(path)
        .arg(&prefix)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    let png = PathBuf::from(format!("{}.png", prefix.display()));
    if status.success() && png.exists() {
        Some(png)
    } else {
        None
    }
}

fn list_archive_entries(path: &Path) -> (Vec<String>, usize) {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let raw_lines: Vec<String> = if name.ends_with(".zip") {
        Command::new("python3")
            .args([
                "-c",
                "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); print('\\n'.join(z.namelist()))",
            ])
            .arg(path)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    } else if name.ends_with(".tar")
        || name.ends_with(".tar.gz")
        || name.ends_with(".tgz")
        || name.ends_with(".tar.xz")
        || name.ends_with(".txz")
        || name.ends_with(".tar.bz2")
        || name.ends_with(".tbz2")
        || name.ends_with(".tar.zst")
        || name.ends_with(".tzst")
    {
        Command::new("tar")
            .args(["-tf"])
            .arg(path)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Command::new("7z")
            .args(["l", "-ba"])
            .arg(path)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter_map(|l| l.split_whitespace().last().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };

    let total = raw_lines.len();
    let sample = raw_lines.into_iter().take(MAX_DIR_ITEMS).collect();
    (sample, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_media_documents_code_archives_and_utf8_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Subfolder");
        fs::create_dir(&dir).unwrap();
        assert_eq!(classify_preview_kind(&dir), PreviewKind::Folder);

        let img = tmp.path().join("photo.PNG");
        let vid = tmp.path().join("clip.mp4");
        let aud = tmp.path().join("track.flac");
        let pdf = tmp.path().join("spec.pdf");
        let tgz = tmp.path().join("bundle.tar.gz");
        let code = tmp.path().join("main.rs");
        let sniff_txt = tmp.path().join("README_NO_EXT");
        let bin = tmp.path().join("firmware.bin");

        fs::write(&sniff_txt, "hello utf8 text file\n").unwrap();
        fs::write(&bin, [0x00, 0xFF, 0x10, 0x00]).unwrap();

        assert_eq!(classify_preview_kind(&img), PreviewKind::Image);
        assert_eq!(classify_preview_kind(&vid), PreviewKind::Video);
        assert_eq!(classify_preview_kind(&aud), PreviewKind::Audio);
        assert_eq!(classify_preview_kind(&pdf), PreviewKind::Pdf);
        assert_eq!(classify_preview_kind(&tgz), PreviewKind::Archive);
        assert_eq!(classify_preview_kind(&code), PreviewKind::Text);
        assert_eq!(classify_preview_kind(&sniff_txt), PreviewKind::Text);
        assert_eq!(classify_preview_kind(&bin), PreviewKind::Generic);
    }

    #[test]
    fn parses_pdfinfo_and_formats_durations_cleanly() {
        let info = parse_pdfinfo("Title: Architecture Spec\nAuthor: NEON\nPages: 42\n");
        assert_eq!(info.pages, 42);
        assert_eq!(info.title.as_deref(), Some("Architecture Spec"));
        assert_eq!(info.author.as_deref(), Some("NEON"));

        assert_eq!(format_mmss(0.0), "0:00");
        assert_eq!(format_mmss(75.9), "1:15");
        assert_eq!(format_mmss(3661.0), "1:01:01");
        assert_eq!(format_file_size(1536), "1.5 KB");
    }
}
