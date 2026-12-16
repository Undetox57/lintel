use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options as UsvgOptions, Tree as UsvgTree};

use crate::model::{ImageData, Notification};

const MAX_CACHE_ENTRIES: usize = 64;

const ICON_SIZES: &[&str] = &["48x48", "32x32", "64x64", "scalable", "24x24", "symbolic"];
const ICON_CATEGORIES: &[&str] = &[
    "apps",
    "status",
    "devices",
    "actions",
    "categories",
    "places",
    "emblems",
    "mimetypes",
];

struct RawImage<'a> {
    data: &'a [u8],
    width: usize,
    height: usize,
    stride: usize,
    channels: usize,
    has_alpha: bool,
}

pub struct IconLoader {
    cache: HashMap<(String, u32), Option<Pixmap>>,
    cached_theme: String,
}

impl IconLoader {
    pub fn new(theme: &str) -> Self {
        Self {
            cache: HashMap::new(),
            cached_theme: theme.to_string(),
        }
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    pub fn resolve_for(
        &mut self,
        notif: &Notification,
        theme: &str,
        target_px: u32,
        radius_px: f32,
    ) -> Option<Pixmap> {
        if target_px == 0 {
            return None;
        }

        if let Some(raw) = notif.image_data.as_ref()
            && let Some(mut px) = decode_image_data(raw, target_px)
        {
            apply_rounded_corners(&mut px, radius_px);
            return Some(px);
        }

        let spec = notif
            .image_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let icon = notif.app_icon.trim();
                (!icon.is_empty()).then_some(icon)
            })?;

        if self.cached_theme != theme {
            self.cache.clear();
            self.cached_theme = theme.to_string();
        }

        let key = (spec.to_string(), target_px);
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }

        let loaded = find_icon_file(spec, theme)
            .and_then(|path| load_icon_file(&path, target_px))
            .map(|mut px| {
                apply_rounded_corners(&mut px, radius_px);
                px
            });

        if self.cache.len() >= MAX_CACHE_ENTRIES {
            self.cache.clear();
        }
        self.cache.insert(key, loaded.clone());
        loaded
    }
}

fn normalize_file_spec(spec: &str) -> Option<PathBuf> {
    if let Some(stripped) = spec.strip_prefix("file://") {
        let decoded = stripped.replace("%20", " ");
        return Some(PathBuf::from(decoded));
    }
    if spec.starts_with('/') {
        return Some(PathBuf::from(spec));
    }
    if let Some(rest) = spec.strip_prefix("~/")
        && let Ok(home) = env::var("HOME")
    {
        return Some(PathBuf::from(home).join(rest));
    }
    None
}

fn find_icon_file(spec: &str, theme: &str) -> Option<PathBuf> {
    if let Some(direct) = normalize_file_spec(spec) {
        return direct.is_file().then_some(direct);
    }

    let mut base_dirs: Vec<PathBuf> = Vec::new();
    if let Ok(home) = env::var("HOME")
        && !home.is_empty()
    {
        let local_icons = PathBuf::from(&home).join(".local/share/icons");
        if !theme.is_empty() {
            base_dirs.push(local_icons.join(theme));
        }
        base_dirs.push(local_icons.join("hicolor"));
    }

    let sys_icons = PathBuf::from("/usr/share/icons");
    if !theme.is_empty() {
        base_dirs.push(sys_icons.join(theme));
    }
    if theme != "Papirus-Dark" {
        base_dirs.push(sys_icons.join("Papirus-Dark"));
    }
    base_dirs.push(sys_icons.join("hicolor"));
    base_dirs.push(sys_icons.join("Adwaita"));

    let candidates = [spec.to_string(), format!("{spec}-symbolic")];
    let exts = ["svg", "png"];

    for base in &base_dirs {
        if !base.is_dir() {
            continue;
        }
        for size in ICON_SIZES {
            let size_dir = base.join(size);
            if !size_dir.is_dir() {
                continue;
            }
            for cat in ICON_CATEGORIES {
                let cat_dir = size_dir.join(cat);
                if !cat_dir.is_dir() {
                    continue;
                }
                for name in &candidates {
                    for ext in &exts {
                        let path = cat_dir.join(format!("{name}.{ext}"));
                        if path.is_file() {
                            return Some(path);
                        }
                    }
                }
            }
        }
    }

    let pixmaps = Path::new("/usr/share/pixmaps");
    for ext in &exts {
        let path = pixmaps.join(format!("{spec}.{ext}"));
        if path.is_file() {
            return Some(path);
        }
    }

    None
}

fn load_icon_file(path: &Path, target_px: u32) -> Option<Pixmap> {
    let bytes = fs::read(path).ok()?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "svg" || bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") {
        render_svg(&bytes, target_px)
    } else if ext == "png" || bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(&bytes, target_px)
    } else {
        None
    }
}

fn render_svg(bytes: &[u8], target_px: u32) -> Option<Pixmap> {
    let tree = UsvgTree::from_data(bytes, &UsvgOptions::default()).ok()?;
    let size = tree.size();
    if size.width() <= 0.0 || size.height() <= 0.0 {
        return None;
    }

    let mut pixmap = Pixmap::new(target_px, target_px)?;
    let target_f = target_px as f32;
    let scale = (target_f / size.width()).min(target_f / size.height());
    let tx = (target_f - size.width() * scale) * 0.5;
    let ty = (target_f - size.height() * scale) * 0.5;
    let transform = Transform::from_scale(scale, scale).post_translate(tx, ty);

    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(pixmap)
}

fn decode_png(bytes: &[u8], target_px: u32) -> Option<Pixmap> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let src = &buf[..info.buffer_size()];

    let w = info.width as usize;
    let h = info.height as usize;
    if w == 0 || h == 0 {
        return None;
    }

    let mut rgba = Vec::with_capacity(w * h * 4);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(src),
        png::ColorType::Rgb => {
            let (chunks, _) = src.as_chunks::<3>();
            for px in chunks {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            let (chunks, _) = src.as_chunks::<2>();
            for px in chunks {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in src {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        png::ColorType::Indexed => return None,
    }

    scale_rgba_to_pixmap(
        &RawImage {
            data: &rgba,
            width: w,
            height: h,
            stride: w * 4,
            channels: 4,
            has_alpha: true,
        },
        target_px,
    )
}

fn decode_image_data(img: &ImageData, target_px: u32) -> Option<Pixmap> {
    if img.width <= 0
        || img.height <= 0
        || img.bits_per_sample != 8
        || (img.channels != 3 && img.channels != 4)
        || img.rowstride < img.width * img.channels
    {
        return None;
    }

    let w = img.width as usize;
    let h = img.height as usize;
    let stride = img.rowstride as usize;
    let ch = img.channels as usize;
    let needed = (h - 1)
        .checked_mul(stride)?
        .checked_add(w.checked_mul(ch)?)?;
    if img.data.len() < needed {
        return None;
    }

    scale_rgba_to_pixmap(
        &RawImage {
            data: &img.data,
            width: w,
            height: h,
            stride,
            channels: ch,
            has_alpha: img.has_alpha && ch == 4,
        },
        target_px,
    )
}

fn sample_pixel(img: &RawImage<'_>, x: usize, y: usize) -> [f32; 4] {
    let idx = y * img.stride + x * img.channels;
    let r = f32::from(img.data[idx]);
    let g = f32::from(img.data[idx + 1]);
    let b = f32::from(img.data[idx + 2]);
    let a = if img.has_alpha {
        f32::from(img.data[idx + 3])
    } else {
        255.0
    };
    [r, g, b, a]
}

fn scale_rgba_to_pixmap(img: &RawImage<'_>, target_px: u32) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(target_px, target_px)?;
    let dst_size = target_px as usize;
    let target_f = target_px as f32;

    let scale = (target_f / (img.width as f32)).min(target_f / (img.height as f32));
    let draw_w = (img.width as f32) * scale;
    let draw_h = (img.height as f32) * scale;
    let off_x = (target_f - draw_w) * 0.5;
    let off_y = (target_f - draw_h) * 0.5;

    let (dst_pixels, _) = pixmap.data_mut().as_chunks_mut::<4>();
    for dy in 0..dst_size {
        let fy = (dy as f32) + 0.5 - off_y;
        if fy < 0.0 || fy >= draw_h {
            continue;
        }
        let sy = ((fy / draw_h) * (img.height as f32) - 0.5).clamp(0.0, (img.height - 1) as f32);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(img.height - 1);
        let wy = sy - (y0 as f32);

        for dx in 0..dst_size {
            let fx = (dx as f32) + 0.5 - off_x;
            if fx < 0.0 || fx >= draw_w {
                continue;
            }
            let sx = ((fx / draw_w) * (img.width as f32) - 0.5).clamp(0.0, (img.width - 1) as f32);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(img.width - 1);
            let wx = sx - (x0 as f32);

            let p00 = sample_pixel(img, x0, y0);
            let p10 = sample_pixel(img, x1, y0);
            let p01 = sample_pixel(img, x0, y1);
            let p11 = sample_pixel(img, x1, y1);

            let mut out = [0.0_f32; 4];
            for (c, slot) in out.iter_mut().enumerate() {
                let top = p00[c] * (1.0 - wx) + p10[c] * wx;
                let bot = p01[c] * (1.0 - wx) + p11[c] * wx;
                *slot = top * (1.0 - wy) + bot * wy;
            }

            let alpha_norm = (out[3] / 255.0).clamp(0.0, 1.0);
            let dst = &mut dst_pixels[dy * dst_size + dx];
            dst[0] = (out[0] * alpha_norm).round().clamp(0.0, 255.0) as u8;
            dst[1] = (out[1] * alpha_norm).round().clamp(0.0, 255.0) as u8;
            dst[2] = (out[2] * alpha_norm).round().clamp(0.0, 255.0) as u8;
            dst[3] = out[3].round().clamp(0.0, 255.0) as u8;
        }
    }

    Some(pixmap)
}

fn apply_rounded_corners(pixmap: &mut Pixmap, radius: f32) {
    let w = pixmap.width() as f32;
    let h = pixmap.height() as f32;
    let r = radius.min(w * 0.5).min(h * 0.5);
    if r <= 0.0 {
        return;
    }

    let pw = pixmap.width() as usize;
    let ph = pixmap.height() as usize;
    let (pixels, _) = pixmap.data_mut().as_chunks_mut::<4>();

    for y in 0..ph {
        for x in 0..pw {
            let fx = (x as f32) + 0.5;
            let fy = (y as f32) + 0.5;
            let cx = fx.clamp(r, w - r);
            let cy = fy.clamp(r, h - r);
            let dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            if dist > r - 0.5 {
                let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
                let px = &mut pixels[y * pw + x];
                px[0] = (f32::from(px[0]) * cov).round() as u8;
                px[1] = (f32::from(px[1]) * cov).round() as u8;
                px[2] = (f32::from(px[2]) * cov).round() as u8;
                px[3] = (f32::from(px[3]) * cov).round() as u8;
            }
        }
    }
}
