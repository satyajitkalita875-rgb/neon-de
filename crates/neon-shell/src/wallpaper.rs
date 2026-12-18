//! NEON DE Desktop Wallpaper Layer (`zwlr_layer_shell_v1` `Layer::Background`).
//!
//! Renders high-resolution desktop wallpapers scaled with `ContentFit::Cover` underneath all
//! desktop windows, top bar, and floating dock, and switches live when theme or wallpaper changes.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Mutex, OnceLock},
    time::UNIX_EPOCH,
};

use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, ContentFit, EventControllerKey,
    GestureClick, Grid, Label, Orientation, Overlay, Picture, gdk, gdk_pixbuf, gio, glib,
    prelude::*,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use neon_ipc::{AppearanceInfo, IpcRequest};
use tracing::info;

use crate::{
    context_menu::ContextMenuOverlay,
    desktop_apps::{load_app_icon, parse_desktop_file},
    file_ops::{
        FINDER_TAG_COLORS, desktop_dir, file_tags_store_path, get_file_tags, icon_for_path,
        open_path,
    },
    ipc_bridge::IpcCommandSender,
};

const BASE_WP_MAX_W: i32 = 1920;
const BASE_WP_MAX_H: i32 = 1080;
const WP_CACHE_MAGIC: &[u8; 4] = b"NWPC";
const WP_CACHE_VERSION: u32 = 1;
const WP_CACHE_HEADER_LEN: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
struct WallpaperBaseCacheKey {
    path: PathBuf,
    mtime_ns: u128,
    len: u64,
}

#[derive(Clone)]
struct CachedWallpaperPixels {
    width: i32,
    height: i32,
    has_alpha: bool,
    rowstride: i32,
    bytes: glib::Bytes,
}

impl CachedWallpaperPixels {
    fn to_pixbuf(&self) -> gdk_pixbuf::Pixbuf {
        gdk_pixbuf::Pixbuf::from_bytes(
            &self.bytes,
            gdk_pixbuf::Colorspace::Rgb,
            self.has_alpha,
            8,
            self.width,
            self.height,
            self.rowstride,
        )
    }

    fn from_pixbuf(pb: &gdk_pixbuf::Pixbuf) -> Option<Self> {
        let width = pb.width();
        let height = pb.height();
        let rowstride = pb.rowstride();
        let has_alpha = pb.has_alpha();
        if width <= 0 || height <= 0 || rowstride <= 0 || pb.bits_per_sample() != 8 {
            return None;
        }
        let pixels = pb.read_pixel_bytes();
        let needed = (rowstride as usize).checked_mul(height as usize)?;
        if pixels.len() < needed {
            return None;
        }
        Some(Self {
            width,
            height,
            has_alpha,
            rowstride,
            bytes: pixels,
        })
    }
}

static WALLPAPER_BASE_CACHE: OnceLock<Mutex<Option<(WallpaperBaseCacheKey, CachedWallpaperPixels)>>> =
    OnceLock::new();

fn wallpaper_cache_dir() -> Option<PathBuf> {
    if let Some(cache_home) = std::env::var_os("XDG_CACHE_HOME")
        && !cache_home.is_empty()
    {
        return Some(PathBuf::from(cache_home).join("neon-de/wallpaper-cache"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/neon-de/wallpaper-cache"))
}

fn wallpaper_cache_key_hash(key: &WallpaperBaseCacheKey) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in key.path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for b in key
        .mtime_ns
        .to_le_bytes()
        .into_iter()
        .chain(key.len.to_le_bytes())
        .chain((BASE_WP_MAX_W as u32).to_le_bytes())
        .chain((BASE_WP_MAX_H as u32).to_le_bytes())
    {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn encode_wallpaper_cache_blob(cached: &CachedWallpaperPixels) -> Vec<u8> {
    let payload = cached.bytes.as_ref();
    let mut out = Vec::with_capacity(WP_CACHE_HEADER_LEN + payload.len());
    out.extend_from_slice(WP_CACHE_MAGIC);
    out.extend_from_slice(&WP_CACHE_VERSION.to_le_bytes());
    out.extend_from_slice(&(cached.width as u32).to_le_bytes());
    out.extend_from_slice(&(cached.height as u32).to_le_bytes());
    out.extend_from_slice(&(cached.rowstride as u32).to_le_bytes());
    out.push(u8::from(cached.has_alpha));
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(payload);
    out
}

fn decode_wallpaper_cache_blob(raw: Vec<u8>) -> Option<CachedWallpaperPixels> {
    if raw.len() <= WP_CACHE_HEADER_LEN || &raw[0..4] != WP_CACHE_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(raw[4..8].try_into().ok()?);
    if version != WP_CACHE_VERSION {
        return None;
    }
    let width = u32::from_le_bytes(raw[8..12].try_into().ok()?) as i32;
    let height = u32::from_le_bytes(raw[12..16].try_into().ok()?) as i32;
    let rowstride = u32::from_le_bytes(raw[16..20].try_into().ok()?) as i32;
    let has_alpha = raw[20] != 0;
    let channels = if has_alpha { 4usize } else { 3usize };
    if width <= 0
        || height <= 0
        || width > 4096
        || height > 4096
        || (rowstride as usize) < (width as usize).checked_mul(channels)?
    {
        return None;
    }
    let payload_len = raw.len() - WP_CACHE_HEADER_LEN;
    let min_needed = (rowstride as usize)
        .checked_mul((height - 1) as usize)?
        .checked_add((width as usize).checked_mul(channels)?)?;
    if payload_len < min_needed {
        return None;
    }
    let mut raw = raw;
    let pixels = raw.split_off(WP_CACHE_HEADER_LEN);
    let slice = glib::Bytes::from_owned(pixels);
    Some(CachedWallpaperPixels {
        width,
        height,
        has_alpha,
        rowstride,
        bytes: slice,
    })
}

fn read_disk_wallpaper_cache(key: &WallpaperBaseCacheKey) -> Option<CachedWallpaperPixels> {
    let dir = wallpaper_cache_dir()?;
    let path = dir.join(format!("wp-{:016x}.nwpc", wallpaper_cache_key_hash(key)));
    let raw = fs::read(path).ok()?;
    decode_wallpaper_cache_blob(raw)
}

fn write_disk_wallpaper_cache_async(key: WallpaperBaseCacheKey, cached: CachedWallpaperPixels) {
    let Some(dir) = wallpaper_cache_dir() else {
        return;
    };
    std::thread::spawn(move || {
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let target = dir.join(format!("wp-{:016x}.nwpc", wallpaper_cache_key_hash(&key)));
        let tmp = dir.join(format!(
            "wp-{:016x}.{}.tmp",
            wallpaper_cache_key_hash(&key),
            std::process::id()
        ));
        let blob = encode_wallpaper_cache_blob(&cached);
        if fs::write(&tmp, &blob).is_ok() {
            let _ = fs::rename(&tmp, &target);
        } else {
            let _ = fs::remove_file(&tmp);
        }
        // Keep at most 4 cached pre-scaled wallpapers on disk (~24 MB max).
        if let Ok(rd) = fs::read_dir(&dir) {
            let mut entries: Vec<(PathBuf, u128)> = rd
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.extension().and_then(|s| s.to_str()) != Some("nwpc") {
                        return None;
                    }
                    let mt = e
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos())
                        .unwrap_or(0);
                    Some((p, mt))
                })
                .collect();
            if entries.len() > 4 {
                entries.sort_by_key(|(_, mt)| std::cmp::Reverse(*mt));
                for (old, _) in entries.into_iter().skip(4) {
                    let _ = fs::remove_file(old);
                }
            }
        }
    });
}

fn load_base_wallpaper_pixbuf(path: &Path) -> Option<gdk_pixbuf::Pixbuf> {
    let meta = fs::metadata(path).ok();
    let cache_key = meta.map(|m| {
        let mtime_ns = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        WallpaperBaseCacheKey {
            path: path.to_path_buf(),
            mtime_ns,
            len: m.len(),
        }
    });

    let mem_cache = WALLPAPER_BASE_CACHE.get_or_init(|| Mutex::new(None));
    if let Some(ref key) = cache_key
        && let Ok(guard) = mem_cache.lock()
        && let Some((ref existing_key, ref pixels)) = *guard
        && existing_key == key
    {
        return Some(pixels.to_pixbuf());
    }

    if let Some(ref key) = cache_key
        && let Some(disk_cached) = read_disk_wallpaper_cache(key)
    {
        let pb = disk_cached.to_pixbuf();
        if let Ok(mut guard) = mem_cache.lock() {
            *guard = Some((key.clone(), disk_cached));
        }
        return Some(pb);
    }

    let pb = gdk_pixbuf::Pixbuf::from_file_at_scale(path, BASE_WP_MAX_W, BASE_WP_MAX_H, true).ok()?;
    if let Some(key) = cache_key
        && let Some(cached) = CachedWallpaperPixels::from_pixbuf(&pb)
    {
        if let Ok(mut guard) = mem_cache.lock() {
            *guard = Some((key.clone(), cached.clone()));
        }
        write_disk_wallpaper_cache_async(key, cached);
    }
    Some(pb)
}

fn load_scaled_pixbuf_fast(path: &Path, max_w: i32, max_h: i32) -> Option<gdk_pixbuf::Pixbuf> {
    if max_w <= 0 || max_h <= 0 {
        return None;
    }
    if max_w <= BASE_WP_MAX_W && max_h <= BASE_WP_MAX_H {
        let base = load_base_wallpaper_pixbuf(path)?;
        let bw = base.width();
        let bh = base.height();
        if bw <= max_w && bh <= max_h {
            return Some(base);
        }
        let scale = (f64::from(max_w) / f64::from(bw)).min(f64::from(max_h) / f64::from(bh));
        let tw = ((f64::from(bw) * scale).round() as i32).max(1);
        let th = ((f64::from(bh) * scale).round() as i32).max(1);
        return base.scale_simple(tw, th, gdk_pixbuf::InterpType::Bilinear);
    }
    gdk_pixbuf::Pixbuf::from_file_at_scale(path, max_w, max_h, true).ok()
}

/// Decodes an image file scaled down to fit within `max_w × max_h` before GPU upload,
/// avoiding multi-hundred-megabyte uncompressed 6K textures and heavy blur bandwidth.
pub fn load_scaled_texture(path: &Path, max_w: i32, max_h: i32) -> Option<gdk::Texture> {
    let pixbuf = load_scaled_pixbuf_fast(path, max_w, max_h)?;
    Some(gdk::Texture::for_pixbuf(&pixbuf))
}

/// Pre-blurs a wallpaper once on the CPU using a fast 3-pass separable box blur (equivalent to
/// a smooth Gaussian blur) with saturation & brightness grading, uploading a static GPU texture.
///
/// Because GTK renders the result as a plain texture blit with **zero** live `filter: blur(...)`
/// shader passes per frame, App Drawer animations and page scrolling stay locked at 60 FPS.
pub fn load_blurred_texture(
    path: &Path,
    max_w: i32,
    max_h: i32,
    radius: usize,
    brightness: f32,
    saturation: f32,
) -> Option<gdk::Texture> {
    let raw_pb = load_scaled_pixbuf_fast(path, max_w, max_h)?;
    let pb = if raw_pb.has_alpha() {
        raw_pb
    } else {
        raw_pb.add_alpha(false, 0, 0, 0).ok()?
    };
    let w = pb.width() as usize;
    let h = pb.height() as usize;
    if w == 0 || h == 0 {
        return None;
    }
    let stride = pb.rowstride() as usize;
    let src_pixels = unsafe { pb.pixels() };
    let mut buf = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_row = &src_pixels[y * stride..y * stride + w * 4];
        let dst_row = &mut buf[y * w * 4..(y + 1) * w * 4];
        dst_row.copy_from_slice(src_row);
    }

    if radius > 0 {
        let mut tmp = vec![0u8; w * h * 4];
        for _ in 0..3 {
            box_blur_h(&buf, &mut tmp, w, h, radius);
            box_blur_v(&tmp, &mut buf, w, h, radius);
        }
    }

    // Apply macOS-like saturation + brightness grading in-place.
    for px in buf.chunks_exact_mut(4) {
        let r = f32::from(px[0]);
        let g = f32::from(px[1]);
        let b = f32::from(px[2]);
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        let nr = ((luma + (r - luma) * saturation) * brightness).clamp(0.0, 255.0);
        let ng = ((luma + (g - luma) * saturation) * brightness).clamp(0.0, 255.0);
        let nb = ((luma + (b - luma) * saturation) * brightness).clamp(0.0, 255.0);
        px[0] = nr as u8;
        px[1] = ng as u8;
        px[2] = nb as u8;
        px[3] = 255;
    }

    let bytes = glib::Bytes::from_owned(buf);
    let tex = gdk::MemoryTexture::new(
        w as i32,
        h as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        w * 4,
    );
    Some(tex.upcast())
}

/// Loads the wallpaper cover-cropped to `output_w × output_h` and returns a blurred top-center
/// `crop_w × crop_h` `cairo::ImageSurface` (`Format::ARgb32`) + average luminance (`0.0..=1.0`) for
/// immediate Cairo Apple Liquid Glass optical refraction when running on a pre-restart compositor.
pub fn load_top_center_blurred_glass_surface(
    path: &Path,
    output_w: i32,
    output_h: i32,
    crop_w: i32,
    crop_h: i32,
    blur_radius: usize,
) -> Option<(gtk4::cairo::ImageSurface, f64)> {
    if output_w <= 0 || output_h <= 0 || crop_w <= 0 || crop_h <= 0 {
        return None;
    }
    let base = load_base_wallpaper_pixbuf(path)?;
    let orig_w = base.width();
    let orig_h = base.height();
    if orig_w <= 0 || orig_h <= 0 {
        return None;
    }
    let half_out_w = (output_w.max(crop_w) / 2).max((crop_w / 2).max(1));
    let half_out_h = (output_h.max(crop_h) / 2).max((crop_h / 2).max(1));
    let cover_scale = (f64::from(half_out_w) / f64::from(orig_w))
        .max(f64::from(half_out_h) / f64::from(orig_h));
    let scaled_w = ((f64::from(orig_w) * cover_scale).round() as i32).max(half_out_w);
    let scaled_h = ((f64::from(orig_h) * cover_scale).round() as i32).max(half_out_h);

    let raw_pb = if scaled_w == orig_w && scaled_h == orig_h {
        base
    } else {
        base.scale_simple(scaled_w, scaled_h, gdk_pixbuf::InterpType::Bilinear)?
    };
    let pb = if raw_pb.has_alpha() {
        raw_pb
    } else {
        raw_pb.add_alpha(false, 0, 0, 0).ok()?
    };
    let pb_w = pb.width() as usize;
    let pb_h = pb.height() as usize;
    let ch_w = ((crop_w / 2).max(1) as usize).min(pb_w);
    let ch_h = ((crop_h / 2).max(1) as usize).min(pb_h);
    if ch_w == 0 || ch_h == 0 {
        return None;
    }
    let stride = pb.rowstride() as usize;
    let src_pixels = unsafe { pb.pixels() };

    // Top-center screen crop inside cover-scaled wallpaper (`y0` aligns screen top edge).
    let x0 = (pb_w.saturating_sub(ch_w)) / 2;
    let y0 = (pb_h.saturating_sub(half_out_h as usize)) / 2;
    let mut buf = vec![0u8; ch_w * ch_h * 4];
    for y in 0..ch_h {
        let sy = (y0 + y).min(pb_h - 1);
        let src_row = &src_pixels[sy * stride + x0 * 4..sy * stride + (x0 + ch_w) * 4];
        let dst_row = &mut buf[y * ch_w * 4..(y + 1) * ch_w * 4];
        dst_row.copy_from_slice(src_row);
    }

    if blur_radius > 0 {
        let mut tmp = vec![0u8; ch_w * ch_h * 4];
        for _ in 0..3 {
            box_blur_h(&buf, &mut tmp, ch_w, ch_h, blur_radius);
            box_blur_v(&tmp, &mut buf, ch_w, ch_h, blur_radius);
        }
    }

    // Apply vibrant Liquid Glass chroma lift + compute average perceptual luminance.
    let mut lum_sum = 0.0_f64;
    let px_count = (ch_w * ch_h).max(1) as f64;
    for px in buf.chunks_exact_mut(4) {
        let r = f32::from(px[0]);
        let g = f32::from(px[1]);
        let b = f32::from(px[2]);
        let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        lum_sum += f64::from(luma) / 255.0;
        px[0] = (luma + (r - luma) * 1.24).clamp(0.0, 255.0) as u8;
        px[1] = (luma + (g - luma) * 1.24).clamp(0.0, 255.0) as u8;
        px[2] = (luma + (b - luma) * 1.24).clamp(0.0, 255.0) as u8;
        px[3] = 255;
    }
    let avg_lum = (lum_sum / px_count).clamp(0.0, 1.0);

    // Bilinearly upsample 2× into crisp `crop_w × crop_h` ARGB32 Cairo ImageSurface.
    let mut surf =
        gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, crop_w, crop_h).ok()?;
    let dst_stride = surf.stride() as usize;
    {
        let mut data = surf.data().ok()?;
        let out_w_u = crop_w as usize;
        let out_h_u = crop_h as usize;
        for dy in 0..out_h_u {
            let fy = ((dy as f32 + 0.5) * (ch_h as f32 / out_h_u as f32) - 0.5)
                .clamp(0.0, (ch_h - 1) as f32);
            let y_lo = fy.floor() as usize;
            let y_hi = (y_lo + 1).min(ch_h - 1);
            let wy = fy - y_lo as f32;
            let row_bytes = &mut data[dy * dst_stride..dy * dst_stride + out_w_u * 4];
            for dx in 0..out_w_u {
                let fx = ((dx as f32 + 0.5) * (ch_w as f32 / out_w_u as f32) - 0.5)
                    .clamp(0.0, (ch_w - 1) as f32);
                let x_lo = fx.floor() as usize;
                let x_hi = (x_lo + 1).min(ch_w - 1);
                let wx = fx - x_lo as f32;

                let p00 = &buf[(y_lo * ch_w + x_lo) * 4..][..4];
                let p10 = &buf[(y_lo * ch_w + x_hi) * 4..][..4];
                let p01 = &buf[(y_hi * ch_w + x_lo) * 4..][..4];
                let p11 = &buf[(y_hi * ch_w + x_hi) * 4..][..4];

                let interp = |c: usize| -> u32 {
                    let top = f32::from(p00[c]) * (1.0 - wx) + f32::from(p10[c]) * wx;
                    let bot = f32::from(p01[c]) * (1.0 - wx) + f32::from(p11[c]) * wx;
                    (top * (1.0 - wy) + bot * wy).clamp(0.0, 255.0).round() as u32
                };
                let r = interp(0);
                let g = interp(1);
                let b = interp(2);
                let pixel = (255u32 << 24) | (r << 16) | (g << 8) | b;
                row_bytes[dx * 4..dx * 4 + 4].copy_from_slice(&pixel.to_ne_bytes());
            }
        }
    }
    Some((surf, avg_lum))
}

fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let win = (2 * r + 1) as u32;
    let wm1 = (w - 1) as isize;
    for y in 0..h {
        let row = y * w * 4;
        let mut sr = 0u32;
        let mut sg = 0u32;
        let mut sb = 0u32;
        for dx in -(r as isize)..=(r as isize) {
            let x = dx.clamp(0, wm1) as usize;
            let idx = row + x * 4;
            sr += u32::from(src[idx]);
            sg += u32::from(src[idx + 1]);
            sb += u32::from(src[idx + 2]);
        }
        for x in 0..w {
            let out = row + x * 4;
            dst[out] = (sr / win) as u8;
            dst[out + 1] = (sg / win) as u8;
            dst[out + 2] = (sb / win) as u8;
            dst[out + 3] = 255;

            let rem_x = (x as isize - r as isize).clamp(0, wm1) as usize;
            let add_x = (x as isize + r as isize + 1).clamp(0, wm1) as usize;
            let rem_i = row + rem_x * 4;
            let add_i = row + add_x * 4;
            sr = sr + u32::from(src[add_i]) - u32::from(src[rem_i]);
            sg = sg + u32::from(src[add_i + 1]) - u32::from(src[rem_i + 1]);
            sb = sb + u32::from(src[add_i + 2]) - u32::from(src[rem_i + 2]);
        }
    }
}

fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let win = (2 * r + 1) as u32;
    let hm1 = (h - 1) as isize;
    for x in 0..w {
        let mut sr = 0u32;
        let mut sg = 0u32;
        let mut sb = 0u32;
        for dy in -(r as isize)..=(r as isize) {
            let y = dy.clamp(0, hm1) as usize;
            let idx = (y * w + x) * 4;
            sr += u32::from(src[idx]);
            sg += u32::from(src[idx + 1]);
            sb += u32::from(src[idx + 2]);
        }
        for y in 0..h {
            let out = (y * w + x) * 4;
            dst[out] = (sr / win) as u8;
            dst[out + 1] = (sg / win) as u8;
            dst[out + 2] = (sb / win) as u8;
            dst[out + 3] = 255;

            let rem_y = (y as isize - r as isize).clamp(0, hm1) as usize;
            let add_y = (y as isize + r as isize + 1).clamp(0, hm1) as usize;
            let rem_i = (rem_y * w + x) * 4;
            let add_i = (add_y * w + x) * 4;
            sr = sr + u32::from(src[add_i]) - u32::from(src[rem_i]);
            sg = sg + u32::from(src[add_i + 1]) - u32::from(src[rem_i + 1]);
            sb = sb + u32::from(src[add_i + 2]) - u32::from(src[rem_i + 2]);
        }
    }
}

const DESKTOP_ROWS_PER_COL: usize = 6;
type QuickLookHook = Rc<RefCell<Option<Box<dyn Fn(Vec<PathBuf>)>>>>;

/// Live background wallpaper + interactive Desktop Icons (`~/Desktop`) surface managed by `neon-shell`.
#[derive(Clone)]
pub struct WallpaperLayer {
    window: ApplicationWindow,
    picture: Picture,
    icons_grid: Grid,
    current_path: Rc<RefCell<Option<PathBuf>>>,
    show_icons: Rc<Cell<bool>>,
    sort_by: Rc<RefCell<String>>,
    last_icon_theme: Rc<RefCell<String>>,
    last_dir_sig: Rc<Cell<u64>>,
    item_tiles: Rc<RefCell<Vec<(PathBuf, Button)>>>,
    selected_paths: Rc<RefCell<Vec<PathBuf>>>,
    on_quick_look: QuickLookHook,
    context_menu: ContextMenuOverlay,
    ipc: IpcCommandSender,
}

impl WallpaperLayer {
    pub fn build(
        app: &Application,
        context_menu: ContextMenuOverlay,
        ipc: IpcCommandSender,
        initial_wallpaper: Option<&str>,
        initial_is_light: bool,
    ) -> Self {
        let window = ApplicationWindow::builder()
            .application(app)
            .title("NEON DE Wallpaper")
            .decorated(false)
            .build();
        window.add_css_class("neon-wallpaper-window");

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_namespace(Some("neon-wallpaper"));
            window.set_layer(Layer::Background);
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Left, true);
            window.set_anchor(Edge::Right, true);
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::OnDemand);
        }

        let overlay = Overlay::new();

        let picture = Picture::new();
        picture.set_content_fit(ContentFit::Cover);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        picture.add_css_class("neon-wallpaper-picture");
        overlay.set_child(Some(&picture));

        let icons_grid = Grid::new();
        icons_grid.add_css_class("neon-desktop-icons-layer");
        icons_grid.set_row_spacing(12);
        icons_grid.set_column_spacing(14);
        icons_grid.set_halign(Align::Start);
        icons_grid.set_valign(Align::Start);
        icons_grid.set_visible(true);
        overlay.add_overlay(&icons_grid);

        let item_tiles: Rc<RefCell<Vec<(PathBuf, Button)>>> = Rc::new(RefCell::new(Vec::new()));
        let selected_paths: Rc<RefCell<Vec<PathBuf>>> = Rc::new(RefCell::new(Vec::new()));
        let on_quick_look: QuickLookHook = Rc::new(RefCell::new(None));

        // Left-clicking empty wallpaper clears Desktop icon selection.
        {
            let clear_click = GestureClick::new();
            clear_click.set_button(1);
            let tiles_c = Rc::clone(&item_tiles);
            let sel_c = Rc::clone(&selected_paths);
            clear_click.connect_pressed(move |_, _, _, _| {
                sel_c.borrow_mut().clear();
                for (_, btn) in tiles_c.borrow().iter() {
                    btn.remove_css_class("selected");
                }
            });
            picture.add_controller(clear_click);
        }

        // Right-clicking empty desktop canvas opens the macOS Desktop Context Menu.
        // Right-clicking an icon tile claims the gesture first and opens the File/Folder menu.
        let right_click = GestureClick::new();
        right_click.set_button(3);
        {
            let cm = context_menu.clone();
            right_click.connect_pressed(move |_, _, x, y| {
                cm.open_desktop_menu(x.round() as i32, y.round() as i32);
            });
        }
        window.add_controller(right_click);

        window.set_child(Some(&overlay));
        window.set_cursor_from_name(Some("default"));
        window.present();

        let layer = Self {
            window,
            picture,
            icons_grid,
            current_path: Rc::new(RefCell::new(None)),
            show_icons: Rc::new(Cell::new(true)),
            sort_by: Rc::new(RefCell::new("name".to_string())),
            last_icon_theme: Rc::new(RefCell::new(String::new())),
            last_dir_sig: Rc::new(Cell::new(0)),
            item_tiles,
            selected_paths,
            on_quick_look,
            context_menu,
            ipc,
        };
        layer.wire_keyboard();
        if let Some(initial_wp) = resolve_wallpaper_path(initial_wallpaper, initial_is_light) {
            layer.apply_path(&initial_wp);
        }
        layer.refresh_icons();
        layer
    }

    /// Registers a hook launched when Desktop files are opened in Quick Look (`Ctrl+Space`/`Space`).
    pub fn set_on_quick_look<F: Fn(Vec<PathBuf>) + 'static>(&self, cb: F) {
        *self.on_quick_look.borrow_mut() = Some(Box::new(cb));
    }

    /// Returns currently selected Desktop icon paths (or empty if none are selected).
    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected_paths.borrow().clone()
    }

    /// Moves Desktop selection one cell in `(dx, dy)` and returns the newly selected path list.
    pub fn step_selection(&self, dx: i32, dy: i32) -> Vec<PathBuf> {
        let tiles = self.item_tiles.borrow();
        if tiles.is_empty() {
            return Vec::new();
        }
        let cur_first = self.selected_paths.borrow().first().cloned();
        let next_idx = if let Some(ref cur) = cur_first
            && let Some(idx) = tiles.iter().position(|(p, _)| p == cur)
        {
            step_desktop_selection_index(idx, tiles.len(), DESKTOP_ROWS_PER_COL, dx, dy)
        } else {
            0
        };
        let next_path = tiles[next_idx].0.clone();
        drop(tiles);
        self.set_single_selection(&next_path);
        vec![next_path]
    }

    fn set_single_selection(&self, path: &Path) {
        {
            let mut sel = self.selected_paths.borrow_mut();
            sel.clear();
            sel.push(path.to_path_buf());
        }
        for (p, btn) in self.item_tiles.borrow().iter() {
            if p == path {
                btn.add_css_class("selected");
            } else {
                btn.remove_css_class("selected");
            }
        }
    }

    fn trigger_quick_look_selected(&self) -> bool {
        let paths = self.selected_paths.borrow().clone();
        if paths.is_empty() {
            return false;
        }
        if let Some(cb) = self.on_quick_look.borrow().as_ref() {
            cb(paths);
            return true;
        }
        false
    }

    fn wire_keyboard(&self) {
        let key_ctrl = EventControllerKey::new();
        key_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let wl = self.clone();
        key_ctrl.connect_key_pressed(move |_, key, _, _| match key {
            gdk::Key::space => {
                if wl.trigger_quick_look_selected() {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            }
            gdk::Key::Left => {
                wl.step_selection(-1, 0);
                glib::Propagation::Stop
            }
            gdk::Key::Right => {
                wl.step_selection(1, 0);
                glib::Propagation::Stop
            }
            gdk::Key::Up => {
                wl.step_selection(0, -1);
                glib::Propagation::Stop
            }
            gdk::Key::Down => {
                wl.step_selection(0, 1);
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                let paths = wl.selected_paths.borrow().clone();
                if paths.is_empty() {
                    return glib::Propagation::Proceed;
                }
                for p in &paths {
                    open_path(p);
                }
                glib::Propagation::Stop
            }
            gdk::Key::Escape => {
                if wl.selected_paths.borrow().is_empty() {
                    return glib::Propagation::Proceed;
                }
                wl.selected_paths.borrow_mut().clear();
                for (_, btn) in wl.item_tiles.borrow().iter() {
                    btn.remove_css_class("selected");
                }
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        self.window.add_controller(key_ctrl);
    }

    /// Updates wallpaper, desktop icon visibility, and sort mode when appearance changes.
    pub fn update(&self, appearance: &AppearanceInfo) {
        let is_light = appearance.theme == "neon_light" || appearance.theme == "light";
        let resolved = resolve_wallpaper_path(appearance.wallpaper.as_deref(), is_light);
        if let Some(path) = resolved
            && self.current_path.borrow().as_ref() != Some(&path)
        {
            self.apply_path(&path);
        }

        let prev_show = self.show_icons.get();
        let eff_icon_theme = neon_system::portals::resolve_effective_icon_theme(
            appearance.icon_theme.as_deref(),
            is_light,
        );
        let icon_theme_changed = *self.last_icon_theme.borrow() != eff_icon_theme;
        if icon_theme_changed {
            *self.last_icon_theme.borrow_mut() = eff_icon_theme;
            crate::desktop_apps::clear_icon_cache();
        }
        let sort_changed = *self.sort_by.borrow() != appearance.desktop_sort_by;
        if sort_changed {
            *self.sort_by.borrow_mut() = appearance.desktop_sort_by.clone();
        }
        if prev_show != appearance.show_desktop_icons {
            self.show_icons.set(appearance.show_desktop_icons);
            self.icons_grid.set_visible(appearance.show_desktop_icons);
            if appearance.show_desktop_icons {
                self.refresh_icons();
                return;
            }
        }
        if appearance.show_desktop_icons {
            let sig = desktop_dir_signature(&desktop_dir());
            if sort_changed || icon_theme_changed || sig != self.last_dir_sig.get() {
                self.refresh_icons();
            }
        }
    }

    /// Enables desktop icon visibility and rescans `~/Desktop` immediately (e.g. after New Folder).
    pub fn force_show_and_refresh(&self) {
        self.show_icons.set(true);
        self.icons_grid.set_visible(true);
        self.refresh_icons();
    }

    /// Lightweight periodic watcher so files/folders created externally appear automatically.
    pub fn poll_dir_if_visible(&self) {
        if !self.show_icons.get() {
            return;
        }
        let sig = desktop_dir_signature(&desktop_dir());
        if sig != self.last_dir_sig.get() {
            self.refresh_icons();
        }
    }

    /// Rescans `~/Desktop` and rebuilds the interactive Desktop icons grid immediately.
    pub fn refresh_icons(&self) {
        let dir = desktop_dir();
        self.last_dir_sig.set(desktop_dir_signature(&dir));
        self.item_tiles.borrow_mut().clear();

        while let Some(child) = self.icons_grid.first_child() {
            self.icons_grid.remove(&child);
        }

        if !self.show_icons.get() {
            self.icons_grid.set_visible(false);
            self.selected_paths.borrow_mut().clear();
            return;
        }
        self.icons_grid.set_visible(true);

        let Ok(rd) = fs::read_dir(&dir) else {
            return;
        };

        struct DesktopEntry {
            path: PathBuf,
            display_name: String,
            icon_spec: String,
            is_dir: bool,
            size: u64,
            modified: u64,
            ext: String,
        }

        let mut entries: Vec<DesktopEntry> = rd
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let fname = e.file_name().to_string_lossy().into_owned();
                if fname.starts_with('.') {
                    return None;
                }
                let meta = fs::metadata(&path).ok();
                let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                let modified = meta
                    .as_ref()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_lowercase();

                let (display_name, icon_spec) = if !is_dir && ext == "desktop" {
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                        && let Some(app) = parse_desktop_file(&path, stem)
                    {
                        (
                            app.name,
                            app.icon.unwrap_or_else(|| "application-x-executable".into()),
                        )
                    } else {
                        (fname.clone(), icon_for_path(&path))
                    }
                } else {
                    (fname.clone(), icon_for_path(&path))
                };

                Some(DesktopEntry {
                    path,
                    display_name,
                    icon_spec,
                    is_dir,
                    size,
                    modified,
                    ext,
                })
            })
            .collect();

        let sort_mode = self.sort_by.borrow().clone();
        entries.sort_by(|a, b| {
            // Folders first unless sorting purely by date modified
            if sort_mode != "modified" && a.is_dir != b.is_dir {
                return b.is_dir.cmp(&a.is_dir);
            }
            match sort_mode.as_str() {
                "modified" => b
                    .modified
                    .cmp(&a.modified)
                    .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase())),
                "size" => b
                    .size
                    .cmp(&a.size)
                    .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase())),
                "type" => a
                    .ext
                    .cmp(&b.ext)
                    .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase())),
                _ => a
                    .display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase()),
            }
        });

        let prev_sel = self.selected_paths.borrow().clone();
        let mut retained_sel: Vec<PathBuf> = Vec::new();
        for (idx, item) in entries.into_iter().take(42).enumerate() {
            let col = (idx / DESKTOP_ROWS_PER_COL) as i32;
            let row = (idx % DESKTOP_ROWS_PER_COL) as i32;

            let tile = Button::new();
            tile.add_css_class("neon-desktop-icon-tile");
            tile.set_tooltip_text(Some(&item.display_name));
            if prev_sel.iter().any(|p| p == &item.path) {
                tile.add_css_class("selected");
                retained_sel.push(item.path.clone());
            }

            let vbox = GtkBox::new(Orientation::Vertical, 6);
            vbox.set_halign(Align::Center);
            vbox.set_valign(Align::Center);

            let icon = load_app_icon(Some(&item.icon_spec), &item.display_name, 48);
            icon.set_halign(Align::Center);
            vbox.append(&icon);

            let lbl = Label::new(Some(&item.display_name));
            lbl.add_css_class("neon-desktop-icon-label");
            lbl.set_halign(Align::Center);
            lbl.set_max_width_chars(12);
            lbl.set_lines(2);
            lbl.set_wrap(true);
            lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
            lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            lbl.set_justify(gtk4::Justification::Center);

            let file_tags = get_file_tags(&item.path);
            if file_tags.is_empty() {
                vbox.append(&lbl);
            } else {
                let lbl_row = GtkBox::new(Orientation::Horizontal, 4);
                lbl_row.set_halign(Align::Center);
                lbl_row.set_valign(Align::Center);
                let dots_box = GtkBox::new(Orientation::Horizontal, 2);
                dots_box.set_valign(Align::Center);
                for tag_name in file_tags.iter().take(3) {
                    if let Some((_, cls, _)) = FINDER_TAG_COLORS
                        .iter()
                        .find(|(n, _, _)| n.eq_ignore_ascii_case(tag_name))
                    {
                        let dot = GtkBox::new(Orientation::Horizontal, 0);
                        dot.add_css_class("neon-desktop-tag-dot");
                        dot.add_css_class(cls);
                        dot.set_size_request(7, 7);
                        dot.set_valign(Align::Center);
                        dots_box.append(&dot);
                    }
                }
                lbl_row.append(&dots_box);
                lbl_row.append(&lbl);
                vbox.append(&lbl_row);
            }

            tile.set_child(Some(&vbox));

            // Single-click selects (Ctrl+Click toggles multi-select); double-click launches/opens
            // with Android launch-origin tracking.
            {
                let click = GestureClick::new();
                click.set_button(1);
                let sel_c = Rc::clone(&self.selected_paths);
                let tiles_c = Rc::clone(&self.item_tiles);
                let tile_c = tile.clone();
                let win_c = self.window.clone();
                let ipc_c = self.ipc.clone();
                let p = item.path.clone();
                click.connect_pressed(move |gesture, n_press, _, _| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    let ctrl = gesture
                        .current_event_state()
                        .contains(gdk::ModifierType::CONTROL_MASK);
                    if ctrl && n_press == 1 {
                        let mut sel = sel_c.borrow_mut();
                        if let Some(pos) = sel.iter().position(|x| x == &p) {
                            sel.remove(pos);
                            tile_c.remove_css_class("selected");
                        } else {
                            sel.push(p.clone());
                            tile_c.add_css_class("selected");
                        }
                    } else {
                        {
                            let mut sel = sel_c.borrow_mut();
                            sel.clear();
                            sel.push(p.clone());
                        }
                        for (_, btn) in tiles_c.borrow().iter() {
                            btn.remove_css_class("selected");
                        }
                        tile_c.add_css_class("selected");
                    }
                    if n_press >= 2 {
                        if let Some(bounds) = tile_c.compute_bounds(&win_c) {
                            let cx = (bounds.x() + bounds.width() * 0.5).round() as i32;
                            let cy = (bounds.y() + bounds.height() * 0.5).round() as i32;
                            ipc_c.send(IpcRequest::SetLaunchOrigin { x: cx, y: cy });
                        }
                        open_path(&p);
                    }
                });
                tile.add_controller(click);
            }

            // Right-click selects tile (preserving multi-selection when already selected)
            // and opens the Files & Folders macOS context menu!
            {
                let rc = GestureClick::new();
                rc.set_button(3);
                let cm = self.context_menu.clone();
                let sel_c = Rc::clone(&self.selected_paths);
                let tiles_c = Rc::clone(&self.item_tiles);
                let win_c = self.window.clone();
                let tile_c = tile.clone();
                let p = item.path.clone();
                rc.connect_pressed(move |gesture, _, lx, ly| {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    {
                        let mut sel = sel_c.borrow_mut();
                        if !sel.iter().any(|x| x == &p) {
                            sel.clear();
                            sel.push(p.clone());
                            for (_, btn) in tiles_c.borrow().iter() {
                                btn.remove_css_class("selected");
                            }
                            tile_c.add_css_class("selected");
                        }
                    }
                    let (sx, sy) = tile_c
                        .compute_bounds(&win_c)
                        .map(|b| ((b.x() as f64 + lx).round() as i32, (b.y() as f64 + ly).round() as i32))
                        .unwrap_or((lx.round() as i32 + 40, ly.round() as i32 + 60));
                    cm.open_file_menu(sx, sy, p.clone());
                });
                tile.add_controller(rc);
            }

            self.item_tiles.borrow_mut().push((item.path, tile.clone()));
            self.icons_grid.attach(&tile, col, row, 1, 1);
        }
        *self.selected_paths.borrow_mut() = retained_sel;
    }

    fn apply_path(&self, path: &Path) {
        if let Some(tex) = load_scaled_texture(path, 1920, 1080) {
            self.picture.set_paintable(Some(&tex));
        } else {
            let file = gio::File::for_path(path);
            self.picture.set_file(Some(&file));
        }
        *self.current_path.borrow_mut() = Some(path.to_path_buf());
        info!(wallpaper = %path.display(), "Applied NEON DE desktop wallpaper");
    }
}

fn desktop_dir_signature(dir: &Path) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let Ok(rd) = fs::read_dir(dir) else {
        return hash;
    };
    let mut items: Vec<(String, u64, u64)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let m = fs::metadata(e.path()).ok();
            let sz = m.as_ref().map(|x| x.len()).unwrap_or(0);
            let mt = m
                .as_ref()
                .and_then(|x| x.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            Some((name, sz, mt))
        })
        .collect();
    items.sort();
    for (name, sz, mt) in items {
        for b in name.as_bytes() {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        for b in sz.to_le_bytes().into_iter().chain(mt.to_le_bytes()) {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    if let Ok(tag_meta) = fs::metadata(file_tags_store_path())
        && let Ok(mod_t) = tag_meta.modified()
        && let Ok(dur) = mod_t.duration_since(UNIX_EPOCH)
    {
        for b in dur.as_nanos().to_le_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    hash
}

pub fn resolve_wallpaper_path(explicit: Option<&str>, is_light: bool) -> Option<PathBuf> {
    if let Some(raw) = explicit
        && !raw.trim().is_empty()
    {
        let p = PathBuf::from(raw);
        if p.exists() {
            return Some(p);
        }
    }

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(h) = home {
        let wp_dir = h.join("Pictures/Wallpapers");
        if is_light {
            for name in [
                "macOS-Sequoia-Light.jpg",
                "macOS-Sonoma-Light.jpg",
                "macOS-Ventura-Light.jpg",
                "macOS-Tahoe-Light.png",
                "macOS-Big-Sur-Day.jpg",
            ] {
                candidates.push(wp_dir.join(name));
            }
        } else {
            for name in [
                "macOS-Sequoia-Dark.jpg",
                "macOS-Sonoma-Dark.jpg",
                "macOS-Monterey-Dark.jpg",
                "macOS-Ventura-Dark.jpg",
                "macOS-Tahoe-Dark.png",
                "macOS-Big-Sur-Night.jpg",
            ] {
                candidates.push(wp_dir.join(name));
            }
        }
        candidates.push(h.join("Pictures/wallpaper.png"));
    }

    if is_light {
        candidates.push(PathBuf::from(
            "/usr/share/backgrounds/Resolute_Raccoon_Wallpaper_Light_3840x2160.png",
        ));
    } else {
        candidates.push(PathBuf::from(
            "/usr/share/backgrounds/Resolute_Raccoon_Wallpaper_Dimmed_3840x2160.png",
        ));
    }

    candidates.into_iter().find(|p| p.exists())
}

/// Computes the next Desktop icon index when stepping `(dx, dy)` in a column-major grid.
pub fn step_desktop_selection_index(
    current: usize,
    total: usize,
    rows_per_col: usize,
    dx: i32,
    dy: i32,
) -> usize {
    if total == 0 || rows_per_col == 0 {
        return 0;
    }
    let cur = current.min(total - 1);
    let step = dx * (rows_per_col as i32) + dy;
    let next = cur as isize + step as isize;
    if next < 0 {
        0
    } else if next as usize >= total {
        total - 1
    } else {
        next as usize
    }
}

/// Edge of the screen where a translucent panel or dock sits over the wallpaper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WallpaperBarEdge {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WallpaperSampleCacheKey {
    path: PathBuf,
    mtime_ns: u128,
    len: u64,
    aspect_milli: u32,
}

static WALLPAPER_EDGE_CACHE: OnceLock<Mutex<HashMap<WallpaperSampleCacheKey, [[f64; 3]; 4]>>> =
    OnceLock::new();

fn cover_crop_rect(w: usize, h: usize, out_aspect: f64) -> (usize, usize, usize, usize) {
    if w == 0 || h == 0 {
        return (0, 0, 0, 0);
    }
    let aspect = out_aspect.clamp(0.4, 4.0);
    let img_aspect = w as f64 / h as f64;
    if img_aspect > aspect {
        let vis_w = ((h as f64 * aspect).round() as usize).clamp(1, w);
        let x0 = (w - vis_w) / 2;
        (x0, 0, x0 + vis_w, h)
    } else {
        let vis_h = ((w as f64 / aspect).round() as usize).clamp(1, h);
        let y0 = (h - vis_h) / 2;
        (0, y0, w, y0 + vis_h)
    }
}

fn edge_band_rect(
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    edge: WallpaperBarEdge,
) -> (usize, usize, usize, usize) {
    let vw = x1.saturating_sub(x0);
    let vh = y1.saturating_sub(y0);
    let band_h = ((vh * 10) / 100).max(1).min(vh);
    let band_w = ((vw * 8) / 100).max(1).min(vw);
    match edge {
        WallpaperBarEdge::Top => (x0, y0, x1, y0 + band_h),
        WallpaperBarEdge::Bottom => (x0, y1 - band_h, x1, y1),
        WallpaperBarEdge::Left => (x0, y0, x0 + band_w, y1),
        WallpaperBarEdge::Right => (x1 - band_w, y0, x1, y1),
    }
}

/// Samples mean sRGB `[r, g, b]` (`0.0..=1.0`) along the visible `ContentFit::Cover` strip at
/// `edge` so translucent bars adapt independently when top and bottom wallpaper edges differ.
pub(crate) fn sample_pixbuf_edge_srgb(
    pb: &gdk_pixbuf::Pixbuf,
    edge: WallpaperBarEdge,
    out_aspect: f64,
) -> Option<[f64; 3]> {
    let w = usize::try_from(pb.width()).ok()?;
    let h = usize::try_from(pb.height()).ok()?;
    let stride = usize::try_from(pb.rowstride()).ok()?;
    let n_channels = usize::try_from(pb.n_channels()).ok()?;
    if w == 0 || h == 0 || n_channels < 3 || stride < w * n_channels {
        return None;
    }

    let (vx0, vy0, vx1, vy1) = cover_crop_rect(w, h, out_aspect);
    let (bx0, by0, bx1, by1) = edge_band_rect(vx0, vy0, vx1, vy1, edge);
    let pixels = unsafe { pb.pixels() };

    let mut sum_r = 0.0_f64;
    let mut sum_g = 0.0_f64;
    let mut sum_b = 0.0_f64;
    let mut count = 0_usize;
    for y in by0..by1 {
        let row = &pixels[y * stride..y * stride + w * n_channels];
        for x in bx0..bx1 {
            let off = x * n_channels;
            sum_r += f64::from(row[off]) / 255.0;
            sum_g += f64::from(row[off + 1]) / 255.0;
            sum_b += f64::from(row[off + 2]) / 255.0;
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let denom = count as f64;
    Some([sum_r / denom, sum_g / denom, sum_b / denom])
}

/// Converts normalized sRGB `[r, g, b]` into WCAG relative luminance (`0.0..=1.0`).
pub fn srgb_relative_luminance(rgb: [f64; 3]) -> f64 {
    let lin = |c: f64| {
        let c = c.clamp(0.0, 1.0);
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

fn edge_index(edge: WallpaperBarEdge) -> usize {
    match edge {
        WallpaperBarEdge::Top => 0,
        WallpaperBarEdge::Bottom => 1,
        WallpaperBarEdge::Left => 2,
        WallpaperBarEdge::Right => 3,
    }
}

/// Resolves and memoizes the sampled sRGB edge color behind a shell bar or dock.
pub fn wallpaper_edge_srgb(
    explicit: Option<&str>,
    is_light: bool,
    edge: WallpaperBarEdge,
    out_w: i32,
    out_h: i32,
) -> Option<[f64; 3]> {
    let path = resolve_wallpaper_path(explicit, is_light)?;
    let meta = fs::metadata(&path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let out_aspect = (f64::from(out_w.max(320)) / f64::from(out_h.max(240))).clamp(0.4, 4.0);
    let key = WallpaperSampleCacheKey {
        path: path.clone(),
        mtime_ns,
        len: meta.len(),
        aspect_milli: (out_aspect * 1000.0).round() as u32,
    };

    let cache = WALLPAPER_EDGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(edges) = guard.get(&key)
    {
        return Some(edges[edge_index(edge)]);
    }

    let pb = load_scaled_pixbuf_fast(&path, 96, 96)?;
    let edges = [
        sample_pixbuf_edge_srgb(&pb, WallpaperBarEdge::Top, out_aspect)?,
        sample_pixbuf_edge_srgb(&pb, WallpaperBarEdge::Bottom, out_aspect)?,
        sample_pixbuf_edge_srgb(&pb, WallpaperBarEdge::Left, out_aspect)?,
        sample_pixbuf_edge_srgb(&pb, WallpaperBarEdge::Right, out_aspect)?,
    ];
    let result = edges[edge_index(edge)];
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 16 {
            guard.clear();
        }
        guard.insert(key, edges);
    }
    Some(result)
}

/// Returns `true` when bar text/icons should be light (`#F8FAFC`/`#FFFFFF`) and `false` for dark
/// ink (`#0B1220`), compositing the bar's own translucent tint over `wall_rgb`.
pub fn effective_bar_uses_light_fg(
    theme_is_light: bool,
    high_contrast: bool,
    is_android: bool,
    reduce_blur: bool,
    is_dock_pill: bool,
    transparency: f32,
    wall_rgb: Option<[f64; 3]>,
) -> bool {
    let fallback_light_fg = !theme_is_light;
    if high_contrast {
        return fallback_light_fg;
    }

    let (bar_rgb, bar_a) = if is_android {
        let a = if is_dock_pill { 0.96 } else { 0.94 };
        let rgb = if theme_is_light {
            [0.94, 0.95, 0.97]
        } else {
            [0.10, 0.11, 0.14]
        };
        (rgb, a)
    } else {
        let raw_t = f64::from(transparency).clamp(0.0, 1.0);
        let a = if reduce_blur {
            raw_t
        } else if is_dock_pill {
            (raw_t * 0.56).clamp(0.0, 0.90)
        } else {
            (raw_t * 0.62).clamp(0.0, 0.92)
        };
        let rgb = if theme_is_light {
            [246.0 / 255.0, 248.0 / 255.0, 253.0 / 255.0]
        } else {
            [16.0 / 255.0, 18.0 / 255.0, 26.0 / 255.0]
        };
        (rgb, a)
    };

    let Some(wall) = wall_rgb else {
        return fallback_light_fg;
    };

    let eff = [
        bar_rgb[0] * bar_a + wall[0] * (1.0 - bar_a),
        bar_rgb[1] * bar_a + wall[1] * (1.0 - bar_a),
        bar_rgb[2] * bar_a + wall[2] * (1.0 - bar_a),
    ];
    let bg_luma = srgb_relative_luminance(eff);
    // Exact WCAG contrast ratio against `#F8FAFC` (`L ≈ 0.956`) vs `#0B1220` (`L ≈ 0.0053`).
    let contrast_light = (0.956 + 0.05) / (bg_luma + 0.05);
    let contrast_dark = (bg_luma + 0.05) / (0.0053 + 0.05);
    contrast_light >= contrast_dark
}

/// Evaluates [`effective_bar_uses_light_fg`] for the live `AppearanceInfo` and bar placement.
pub fn appearance_bar_uses_light_fg(
    appearance: &AppearanceInfo,
    is_dock_pill: bool,
    edge: WallpaperBarEdge,
    out_w: i32,
    out_h: i32,
) -> bool {
    let theme_is_light = appearance.theme == "neon_light" || appearance.theme == "light";
    let is_android = appearance.ui_style.eq_ignore_ascii_case("android");
    let reduce_blur = appearance.reduce_blur || appearance.blur_strength <= 0.01;
    let transparency = if is_dock_pill {
        appearance.dock_transparency
    } else {
        appearance.panel_transparency
    };
    let wall_rgb = wallpaper_edge_srgb(
        appearance.wallpaper.as_deref(),
        theme_is_light,
        edge,
        out_w,
        out_h,
    );
    effective_bar_uses_light_fg(
        theme_is_light,
        appearance.high_contrast,
        is_android,
        reduce_blur,
        is_dock_pill,
        transparency,
        wall_rgb,
    )
}

/// Applies `.bar-on-dark` or `.bar-on-light` on `widget`, returning `true` when the class state
/// changed (including first-time assignment).
pub fn sync_bar_contrast_classes(widget: &impl IsA<gtk4::Widget>, light_fg: bool) -> bool {
    let want = if light_fg {
        "bar-on-dark"
    } else {
        "bar-on-light"
    };
    let stale = if light_fg {
        "bar-on-light"
    } else {
        "bar-on-dark"
    };
    let mut changed = false;
    if widget.has_css_class(stale) {
        widget.remove_css_class(stale);
        changed = true;
    }
    if !widget.has_css_class(want) {
        widget.add_css_class(want);
        changed = true;
    }
    changed
}

/// Removes both adaptive contrast classes when a container is inactive (e.g. dock inside taskbar).
pub fn clear_bar_contrast_classes(widget: &impl IsA<gtk4::Widget>) {
    widget.remove_css_class("bar-on-dark");
    widget.remove_css_class("bar-on-light");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_selection_steps_across_rows_and_columns_clamped() {
        assert_eq!(step_desktop_selection_index(0, 10, 6, 0, 1), 1);
        assert_eq!(step_desktop_selection_index(1, 10, 6, 1, 0), 7);
        assert_eq!(step_desktop_selection_index(7, 10, 6, -1, 0), 1);
        assert_eq!(step_desktop_selection_index(0, 10, 6, -1, 0), 0);
        assert_eq!(step_desktop_selection_index(8, 10, 6, 1, 0), 9);
    }

    #[test]
    fn transparent_bar_adapts_text_polarity_to_wallpaper_brightness() {
        let dark_wall = Some([0.07, 0.06, 0.12]);
        let light_wall = Some([0.90, 0.92, 0.96]);

        // Transparent Light theme bar over a dark wallpaper must render white text/icons.
        assert!(effective_bar_uses_light_fg(
            true, false, false, false, false, 0.0, dark_wall
        ));
        // Transparent Dark theme bar over a light wallpaper must render dark text/icons.
        assert!(!effective_bar_uses_light_fg(
            false, false, false, false, false, 0.0, light_wall
        ));
        // Mostly opaque Light theme bar stays dark text even on a dark wallpaper.
        assert!(!effective_bar_uses_light_fg(
            true, false, false, false, false, 0.90, dark_wall
        ));
        // Android M3 opaque Light bar and High Contrast always keep theme polarity.
        assert!(!effective_bar_uses_light_fg(
            true, false, true, false, false, 0.0, dark_wall
        ));
        assert!(effective_bar_uses_light_fg(
            false, true, false, false, false, 0.0, light_wall
        ));
    }

    #[test]
    fn split_wallpaper_samples_top_and_bottom_strips_independently() {
        let mut raw = vec![0_u8; 64 * 36 * 3];
        for y in 0..36_usize {
            let val = if y < 18 { 20_u8 } else { 235_u8 };
            for x in 0..64_usize {
                let off = (y * 64 + x) * 3;
                raw[off] = val;
                raw[off + 1] = val;
                raw[off + 2] = val;
            }
        }
        let pb = gdk_pixbuf::Pixbuf::from_bytes(
            &glib::Bytes::from_owned(raw),
            gdk_pixbuf::Colorspace::Rgb,
            false,
            8,
            64,
            36,
            64 * 3,
        );
        let top = sample_pixbuf_edge_srgb(&pb, WallpaperBarEdge::Top, 16.0 / 9.0)
            .expect("sample top");
        let bottom = sample_pixbuf_edge_srgb(&pb, WallpaperBarEdge::Bottom, 16.0 / 9.0)
            .expect("sample bottom");
        assert!(srgb_relative_luminance(top) < 0.05);
        assert!(srgb_relative_luminance(bottom) > 0.75);
    }

    #[test]
    fn wallpaper_cache_blob_roundtrips_and_rejects_corrupt_data() {
        let pixels = vec![42_u8; 32 * 18 * 3];
        let cached = CachedWallpaperPixels {
            width: 32,
            height: 18,
            has_alpha: false,
            rowstride: 32 * 3,
            bytes: glib::Bytes::from_owned(pixels.clone()),
        };
        let encoded = encode_wallpaper_cache_blob(&cached);
        let decoded = decode_wallpaper_cache_blob(encoded).expect("valid cache blob");
        assert_eq!(decoded.width, 32);
        assert_eq!(decoded.height, 18);
        assert!(!decoded.has_alpha);
        assert_eq!(decoded.rowstride, 32 * 3);
        assert_eq!(decoded.bytes.as_ref(), pixels.as_slice());

        assert!(decode_wallpaper_cache_blob(b"BAD!".to_vec()).is_none());
        assert!(decode_wallpaper_cache_blob(vec![0u8; 24]).is_none());
    }
}
