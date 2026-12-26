//! 用户自定义背景图：安全校验、受限 PNG/JPEG 解码、像素预算与尺寸收敛、原子落盘与 Cover 绘制。
//! 所有写入均限制在启动器 root/backgrounds 目录内，相对路径经 core::paths 白名单校验。

use crate::ui::theme::Palette;
use egui::{Color32, CornerRadius, ImageData, Painter, Rect, TextureHandle, vec2};
use image::GenericImageView;
use startrail_core::hash::sha1_bytes;
use startrail_core::paths::safe_relative_path;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_IMAGE_PIXELS: u64 = 16_000_000;
pub const MAX_TEXTURE_WIDTH: u32 = 1920;
pub const MAX_TEXTURE_HEIGHT: u32 = 1080;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn allowed_format(path: &Path) -> Result<image::ImageFormat, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => Ok(image::ImageFormat::Png),
        "jpg" | "jpeg" => Ok(image::ImageFormat::Jpeg),
        _ => Err("仅支持 PNG / JPEG 图片".into()),
    }
}

fn looks_like_url(path: &Path) -> bool {
    // Windows canonicalize() yields a verbatim drive path (\\?\C:\...).
    // Accept only this absolute local-drive prefix, never UNC, device namespaces,
    // or generic verbatim prefixes (including GLOBALROOT).
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            match prefix.kind() {
                Prefix::VerbatimDisk(_) if path.is_absolute() => return false,
                Prefix::Verbatim(_) | Prefix::VerbatimUNC(_, _) | Prefix::DeviceNS(_)
                | Prefix::UNC(_, _) | Prefix::VerbatimDisk(_) => return true,
                Prefix::Disk(_) => {}
            }
        }
    }
    let s = path.to_string_lossy();
    let mut chars = s.chars();
    if chars.next().is_some_and(|c| c == '/' || c == '\\')
        && chars.next().is_some_and(|c| c == '/' || c == '\\')
        || s.to_ascii_lowercase().starts_with("data:")
    {
        return true;
    }
    // 任意 scheme://（http、https、file、ftp 等）
    if let Some(pos) = s.find("://") {
        if pos > 0 && pos <= 12 {
            let head = &s[..pos];
            if head.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
                && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            {
                return true;
            }
        }
    }
    false
}

/// 拒绝符号链接、Windows junction 与其它 reparse point。
fn is_reparse_metadata(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn checked_regular_metadata(path: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path).map_err(|_| "无法读取所选图片".to_string())?;
    if !meta.is_file() || is_reparse_metadata(&meta) {
        return Err("所选路径不是普通文件".into());
    }
    Ok(meta)
}

/// Reject URLs, unsupported extensions, symlinks/non-regular files, >10 MiB files. No I/O decoding.
pub fn validate_local_image(path: &std::path::Path) -> Result<(), String> {
    if path.as_os_str().is_empty() || looks_like_url(path) {
        return Err("仅允许本地图片路径".into());
    }
    if path.file_name().is_none() {
        return Err("图片路径缺少文件名".into());
    }
    allowed_format(path)?;
    let meta = checked_regular_metadata(path)?;
    if meta.len() > MAX_IMAGE_BYTES {
        return Err("图片超过 10 MiB 上限".into());
    }
    Ok(())
}

fn decoder_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_IMAGE_PIXELS * 8);
    limits
}

fn guess_allowed_format(bytes: &[u8]) -> Result<image::ImageFormat, String> {
    match image::guess_format(bytes) {
        Ok(image::ImageFormat::Png) => Ok(image::ImageFormat::Png),
        Ok(image::ImageFormat::Jpeg) => Ok(image::ImageFormat::Jpeg),
        _ => Err("文件内容不是 PNG / JPEG".into()),
    }
}

fn check_pixels(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 {
        return Err("图片尺寸无效".into());
    }
    if (w as u64) * (h as u64) > MAX_IMAGE_PIXELS {
        return Err("图片像素超过 1600 万上限".into());
    }
    Ok(())
}

fn check_texture_size(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || w > MAX_TEXTURE_WIDTH || h > MAX_TEXTURE_HEIGHT {
        return Err("背景图片尺寸超过显示上限".into());
    }
    Ok(())
}

struct CheckedImage {
    bytes: Vec<u8>,
    format: image::ImageFormat,
}

/// 导入与读取共用：校验普通文件，单次 open + take(MAX_BYTES + 1) 有界读取，
/// 并从同一字节缓冲 sniff 真实 PNG/JPEG 格式。
fn read_checked_image_bytes(path: &Path) -> Result<CheckedImage, String> {
    validate_local_image(path)?;
    let file = File::open(path).map_err(|_| "无法打开图片".to_string())?;
    let meta = file.metadata().map_err(|_| "无法读取图片元数据".to_string())?;
    if !meta.is_file() || is_reparse_metadata(&meta) || meta.len() > MAX_IMAGE_BYTES {
        return Err("图片不是普通文件或超过 10 MiB 上限".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取图片".to_string())?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err("图片超过 10 MiB 上限".into());
    }
    let format = guess_allowed_format(&bytes)?;
    Ok(CheckedImage { bytes, format })
}

/// 解码前先从头部读取尺寸并执行像素预算，避免像素炸弹进入完整解码。
fn header_dimensions(bytes: &[u8], format: image::ImageFormat) -> Result<(u32, u32), String> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(decoder_limits());
    let (w, h) = reader
        .into_dimensions()
        .map_err(|_| "图片尺寸解析失败".to_string())?;
    check_pixels(w, h)?;
    Ok((w, h))
}

fn decode_checked(bytes: &[u8], format: image::ImageFormat) -> Result<image::DynamicImage, String> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(decoder_limits());
    let img = reader.decode().map_err(|_| "图片解码失败".to_string())?;
    check_pixels(img.width(), img.height())?;
    Ok(img)
}

/// 真实 `<root>/backgrounds` 父目录必须存在且不是符号链接 / junction / reparse point，
/// 并且规范化后严格是 `real_root` 的直接子目录；新目标不存在也不能绕过越根检查。
fn safe_backgrounds_parent(root: &Path) -> Result<PathBuf, String> {
    let real_root = fs::canonicalize(root).map_err(|_| "启动器根目录无效".to_string())?;
    let backgrounds = real_root.join("backgrounds");
    match fs::symlink_metadata(&backgrounds) {
        Ok(meta) => {
            if !meta.is_dir() || is_reparse_metadata(&meta) {
                return Err("背景目录非法或为链接".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&backgrounds).map_err(|_| "无法创建背景目录".to_string())?;
        }
        Err(_) => return Err("无法读取背景目录".into()),
    }
    let real_parent =
        fs::canonicalize(&backgrounds).map_err(|_| "无法解析背景目录".to_string())?;
    if real_parent.parent() != Some(real_root.as_path())
        || real_parent.file_name().and_then(|s| s.to_str()) != Some("backgrounds")
    {
        return Err("背景目录越界".into());
    }
    Ok(real_parent)
}

/// 严格两组件 `backgrounds/<name>`；目标若已存在必须不是链接/非普通文件。
fn checked_background_target(root: &Path, safe_rel: &Path) -> Result<(PathBuf, String), String> {
    let mut comps = safe_rel.components();
    let dir = comps.next().and_then(|c| c.as_os_str().to_str());
    let name = comps.next().and_then(|c| c.as_os_str().to_str());
    if dir != Some("backgrounds") || name.is_none() || comps.next().is_some() {
        return Err("仅允许 backgrounds 下的单一文件名".into());
    }
    let name = name.unwrap();
    let parent = safe_backgrounds_parent(root)?;
    let dst = parent.join(name);
    match fs::symlink_metadata(&dst) {
        Ok(meta) => {
            if !meta.is_file() || is_reparse_metadata(&meta) {
                return Err("背景目标不是普通文件".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("无法读取背景目标".into()),
    }
    Ok((dst, name.to_owned()))
}

/// 内容寻址落盘：已存在且字节完全一致（有界读取）时直接复用；
/// 内容冲突安全失败；绝不先删除目标文件再 rename。
fn atomic_write(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err("图片超过 10 MiB 上限".into());
    }
    let dst = dir.join(name);
    match fs::symlink_metadata(&dst) {
        Ok(meta) => {
            if !meta.is_file() || is_reparse_metadata(&meta) {
                return Err("背景目标不是普通文件".into());
            }
            let mut existing = Vec::new();
            File::open(&dst)
                .map_err(|_| "无法读取既有背景文件".to_string())?
                .take(MAX_IMAGE_BYTES + 1)
                .read_to_end(&mut existing)
                .map_err(|_| "无法读取既有背景文件".to_string())?;
            if existing.as_slice() == bytes {
                return Ok(());
            }
            return Err("背景文件已存在且内容不一致".into());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err("无法读取背景目标".into()),
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(
        ".{}.{}.{}.{:x}.tmp",
        name,
        std::process::id(),
        nanos,
        seq
    ));
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|_| "无法创建临时背景文件".to_string())?;
        let res = f
            .write_all(bytes)
            .and_then(|_| f.flush())
            .and_then(|_| f.sync_all());
        drop(f);
        if let Err(_) = res {
            let _ = fs::remove_file(&tmp);
            return Err("写入临时背景文件失败".into());
        }
    }
    // Unix 用 hard_link 原子创建且绝不覆盖并发产生的目标；Windows 用 rename（已排除存在目标）。
    #[cfg(unix)]
    let placed = fs::hard_link(&tmp, &dst);
    #[cfg(windows)]
    let placed = fs::rename(&tmp, &dst);
    if placed.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err("背景文件落盘失败".into());
    }
    #[cfg(unix)]
    let _ = fs::remove_file(&tmp);
    Ok(())
}

/// Decode PNG/JPEG only via `image` crate (default features off), enforce pixel budget,
/// resize to fit 1920x1080 (image::imageops::thumbnail), re-encode PNG,
/// write atomically into `<root>/backgrounds/bg_<sha1>.png`, return
/// (safe relative path "backgrounds/bg_<sha1>.png", egui::ImageData) for cache.
/// Must call startrail_core::paths::safe_relative_path on the returned relative path.
pub fn process_local_image(
    path: &std::path::Path,
    root: &std::path::Path,
) -> Result<(String, ImageData), String> {
    let ext_fmt = allowed_format(path)?;
    let checked = read_checked_image_bytes(path)?;
    if checked.format != ext_fmt {
        return Err("图片内容与扩展名不一致".into());
    }
    header_dimensions(&checked.bytes, checked.format)?;
    let img = decode_checked(&checked.bytes, checked.format)?;
    let (dw, dh) = img.dimensions();

    // 等比例收敛到 1920x1080 以内
    let scale = (MAX_TEXTURE_WIDTH as f32 / dw as f32)
        .min(MAX_TEXTURE_HEIGHT as f32 / dh as f32)
        .min(1.0);
    let nw = ((dw as f32 * scale).round() as u32).clamp(1, MAX_TEXTURE_WIDTH);
    let nh = ((dh as f32 * scale).round() as u32).clamp(1, MAX_TEXTURE_HEIGHT);
    let fitted = if (nw, nh) != (dw, dh) {
        image::DynamicImage::ImageRgba8(image::imageops::thumbnail(&img, nw, nh))
    } else {
        img
    };
    check_texture_size(fitted.width(), fitted.height())?;
    let rgba = fitted.to_rgba8();
    let fw = rgba.width() as usize;
    let fh = rgba.height() as usize;
    let image_data = ImageData::Color(std::sync::Arc::new(egui::ColorImage::from_rgba_unmultiplied(
        [fw, fh],
        rgba.as_raw(),
    )));

    // 重编码为 PNG 后计算内容哈希并原子落盘
    let mut png = Vec::with_capacity(64 * 1024);
    rgba.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|_| "PNG 编码失败".to_string())?;
    if png.len() as u64 > MAX_IMAGE_BYTES {
        return Err("图片超过 10 MiB 上限".into());
    }
    let sha1 = sha1_bytes(&png);
    let rel = format!("backgrounds/bg_{sha1}.png");
    let safe_rel = safe_relative_path(&rel).map_err(|_| "背景路径校验失败".to_string())?;
    let (dst, name) = checked_background_target(root, &safe_rel)?;
    let parent = dst
        .parent()
        .ok_or_else(|| "背景目标路径缺少父目录".to_string())?;
    atomic_write(parent, &name, &png)?;
    Ok((rel, image_data))
}

/// Load a controlled relative path from `<root>` into egui::ImageData; returns Err on missing/invalid.
pub fn load_stored_image(root: &std::path::Path, rel: &str) -> Result<ImageData, String> {
    let safe_rel = safe_relative_path(rel).map_err(|_| "路径校验失败".to_string())?;
    let comps: Vec<_> = safe_rel.components().collect();
    if comps.len() != 2 || comps[0].as_os_str() != "backgrounds" {
        return Err("仅允许加载 backgrounds 下的图片".into());
    }
    let fmt = allowed_format(&safe_rel)?;
    let (full, _name) = checked_background_target(root, &safe_rel)?;
    let checked = read_checked_image_bytes(&full)?;
    if checked.format != fmt {
        return Err("背景图片格式不匹配".into());
    }
    header_dimensions(&checked.bytes, checked.format)?;
    let img = decode_checked(&checked.bytes, checked.format)?;
    check_texture_size(img.width(), img.height())?;
    let rgba = img.to_rgba8();
    Ok(ImageData::Color(std::sync::Arc::new(
        egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()),
    )))
}

/// Bundled original art. The bytes are local, bounded and decoded only when the Home
/// scene first needs a texture; no external asset or network is required.
pub const BUILTIN_WALLPAPER_JPEG: &[u8] = include_bytes!("../../assets/startrail-valley.jpg");

pub fn load_builtin_wallpaper() -> Result<ImageData, String> {
    // ImageData shares decoded pixels through Arc; at most one bounded process decode.
    static BUILTIN_CACHE: std::sync::OnceLock<Result<ImageData, String>> = std::sync::OnceLock::new();
    BUILTIN_CACHE.get_or_init(decode_builtin_wallpaper).clone()
}

fn decode_builtin_wallpaper() -> Result<ImageData, String> {
    if BUILTIN_WALLPAPER_JPEG.len() as u64 > MAX_IMAGE_BYTES {
        return Err("内置壁纸超过大小限制".into());
    }
    let format = image::ImageFormat::Jpeg;
    header_dimensions(BUILTIN_WALLPAPER_JPEG, format)?;
    let img = decode_checked(BUILTIN_WALLPAPER_JPEG, format)?;
    check_texture_size(img.width(), img.height())?;
    let rgba = img.to_rgba8();
    Ok(ImageData::Color(std::sync::Arc::new(
        egui::ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            rgba.as_raw(),
        ),
    )))
}

/// Home and Settings use one GPU texture per context instead of separately
/// decoding/uploading the same original image. No database or device state.
pub fn load_builtin_wallpaper_texture(ctx: &egui::Context) -> Result<TextureHandle, String> {
    let id = egui::Id::new("startrail-shared-builtin-valley");
    if let Some(tex) = ctx.memory(|m| m.data.get_temp::<TextureHandle>(id)) {
        return Ok(tex);
    }
    let tex = ctx.load_texture("startrail-builtin-valley-wallpaper",
        load_builtin_wallpaper()?, egui::TextureOptions::LINEAR);
    ctx.memory_mut(|m| m.data.insert_temp(id, tex.clone()));
    Ok(tex)
}

fn premul_alpha(c: Color32, factor: f32) -> Color32 {
    let [r, g, b, a] = c.to_array();
    let k = factor.clamp(0.0, 1.0);
    Color32::from_rgba_premultiplied(
        (r as f32 * k).round() as u8,
        (g as f32 * k).round() as u8,
        (b as f32 * k).round() as u8,
        (a as f32 * k).round() as u8,
    )
}

/// Paint cached user background image covering `rect` with brightness/opacity (letterbox/cover fit),
/// blended over p.bg; keeps text legible via a subtle scrim. `None` => just flat p.bg.
pub fn paint_user_background(
    painter: &Painter,
    rect: Rect,
    texture: Option<(&TextureHandle, f32, f32)>,
    p: &Palette,
) {
    if !rect.is_positive()
        || !rect.min.x.is_finite() || !rect.min.y.is_finite()
        || !rect.max.x.is_finite() || !rect.max.y.is_finite()
    {
        return;
    }
    let painter = painter.with_clip_rect(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, p.bg);
    let Some((handle, brightness, opacity)) = texture else {
        return;
    };
    let opacity = opacity.clamp(0.0, 1.0);
    if opacity <= 0.001 {
        return;
    }
    let [tw, th] = handle.resolution();
    if tw == 0 || th == 0 {
        return;
    }
    let brightness = brightness.clamp(0.0, 2.0);

    // Cover 适配：按较大比例缩放，再裁剪 UV 到目标矩形
    let scale = (rect.width() / tw as f32).max(rect.height() / th as f32);
    let dw = (tw as f32 * scale).max(1.0);
    let dh = (th as f32 * scale).max(1.0);
    let left = rect.center().x - dw * 0.5;
    let top = rect.center().y - dh * 0.5;
    let u0 = ((rect.left() - left) / dw).clamp(0.0, 1.0);
    let u1 = ((rect.right() - left) / dw).clamp(0.0, 1.0);
    let v0 = ((rect.top() - top) / dh).clamp(0.0, 1.0);
    let v1 = ((rect.bottom() - top) / dh).clamp(0.0, 1.0);
    let uv = Rect::from_min_max(egui::pos2(u0, v0), egui::pos2(u1, v1));

    let mul = (brightness.min(1.0) * 255.0).round() as u8;
    let rgb = (mul as f32 * opacity).round() as u8;
    let alpha = (opacity * 255.0).round() as u8;
    painter.image(handle.id(), rect, uv, Color32::from_rgba_premultiplied(rgb, rgb, rgb, alpha));

    // 提亮超过 1.0 的剩余部分以加色方式叠加，保证不损失纹理层次
    if brightness > 1.0 {
        let add = ((brightness - 1.0) * 110.0 * opacity).round() as u8;
        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_additive_luminance(add));
    }
    // 轻微遮罩保障文字可读性
    let scrim = premul_alpha(p.surface, if p.is_dark { 0.24 } else { 0.14 } * opacity);
    painter.rect_filled(rect, CornerRadius::ZERO, scrim);
}

#[cfg(test)]
mod tests {
    #[test]
    fn bundled_original_wallpaper_decodes_within_texture_budget() {
        let decoded = super::load_builtin_wallpaper().expect("bundled JPEG must decode");
        assert_eq!(decoded.size(), [1672, 941]);
        assert!(super::BUILTIN_WALLPAPER_JPEG.len() < 1024 * 1024);
    }

    use super::*;
    use crate::ui::theme;
    use startrail_core::model::ThemeMode;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "startrail-bg-test-{}-{}-{}",
            tag,
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(8, 6, image::Rgba([40, 90, 170, 255]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn tiny_jpeg() -> Vec<u8> {
        let img = image::RgbImage::from_pixel(8, 6, image::Rgb([40, 90, 170]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([40, 90, 170, 255]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn bomb_png(w: u32, h: u32) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut c = 0xffff_ffff_u32;
            for &b in data {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = b"IHDR".to_vec();
        chunk.extend_from_slice(&w.to_be_bytes());
        chunk.extend_from_slice(&h.to_be_bytes());
        chunk.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        png.extend_from_slice(&chunk);
        png.extend_from_slice(&crc32(&chunk).to_be_bytes());
        png
    }

    #[test]
    fn validate_rejects_urls_bad_extensions_and_oversize() {
        for bad in [
            "https://example.com/a.png",
            "http://example.com/a.png",
            "file:///tmp/a.png",
            "data:image/png;base64,AAAA",
            "//server/share/a.png",
            "\\\\server\\share\\a.png",
            "",
        ] {
            assert!(validate_local_image(Path::new(bad)).is_err(), "should reject {bad:?}");
        }
        let root = temp_root("validate");
        let txt = root.join("a.txt");
        fs::write(&txt, b"hello").unwrap();
        assert!(validate_local_image(&txt).is_err());
        let big = root.join("big.png");
        let f = File::create(&big).unwrap();
        f.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        assert!(validate_local_image(&big).is_err());
        assert!(process_local_image(&big, &root).err().is_some());
        let dir_png = root.join("dir.png");
        fs::create_dir(&dir_png).unwrap();
        assert!(validate_local_image(&dir_png).is_err());
        assert!(process_local_image(&dir_png, &root).err().is_some());
        let ok = root.join("ok.PNG");
        fs::write(&ok, tiny_png()).unwrap();
        assert!(validate_local_image(&ok).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_local_drive_is_allowed_but_unc_and_devices_are_rejected() {
        let root = temp_root("verbatim-drive");
        let source = root.join("source.png");
        fs::write(&source, tiny_png()).unwrap();
        let canonical = fs::canonicalize(&source).unwrap();
        assert!(validate_local_image(&canonical).is_ok());
        for bad in [
            r"\\?\UNC\server\share\a.png",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\a.png",
            r"\\.\C:\a.png",
            r"\\server\share\a.png",
            r"\/server/share/a.png",
        ] {
            assert!(looks_like_url(Path::new(bad)), "must reject {bad:?}");
            assert!(validate_local_image(Path::new(bad)).is_err());
        }
        let (rel, _) = process_local_image(&canonical, &root).unwrap();
        assert_eq!(load_stored_image(&root, &rel).unwrap().resolution(), [8, 6]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn process_and_load_stored_image_contained() {
        let root = temp_root("process");
        let src = root.join("source.png");
        fs::write(&src, tiny_png()).unwrap();
        let (rel, data) = process_local_image(&src, &root).unwrap();
        assert!(rel.starts_with("backgrounds/bg_"));
        assert!(rel.ends_with(".png"));
        assert_eq!(safe_relative_path(&rel).unwrap(), PathBuf::from(&rel));
        assert_eq!(data.resolution(), [8, 6]);
        let stored = root.join(&rel);
        assert!(stored.exists());
        let loaded = load_stored_image(&root, &rel).unwrap();
        assert_eq!(loaded.resolution(), [8, 6]);
        for bad in ["../escape.png", "/etc/passwd", "outside/a.png", "backgrounds/a/b.png"] {
            let err = load_stored_image(&root, bad).err().expect("必须拒绝非法路径");
            assert!(!err.contains(&root.to_string_lossy().into_owned()), "路径泄露: {err}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_pixel_bomb_header() {
        let root = temp_root("bomb");
        let src = root.join("bomb.png");
        fs::write(&src, bomb_png(5000, 5000)).unwrap();
        assert!(process_local_image(&src, &root).is_err());
        // 缓存图同样必须在解码前执行头部尺寸与像素预算校验。
        let bg = root.join("backgrounds");
        fs::create_dir_all(&bg).unwrap();
        fs::write(bg.join("evil.png"), bomb_png(5000, 5000)).unwrap();
        assert!(load_stored_image(&root, "backgrounds/evil.png").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resizes_to_texture_limit_and_load_rejects_oversized_cached_image() {
        let root = temp_root("resize");
        let src = root.join("large.png");
        fs::write(&src, png_bytes(2400, 1600)).unwrap();
        let (rel, data) = process_local_image(&src, &root).unwrap();
        let [w, h] = data.resolution();
        assert!(w <= MAX_TEXTURE_WIDTH as usize && h <= MAX_TEXTURE_HEIGHT as usize);
        assert_eq!([w, h], [1620, 1080]);
        assert_eq!(load_stored_image(&root, &rel).unwrap().resolution(), [w, h]);
        let bg = root.join("backgrounds");
        fs::write(bg.join("too-big.png"), png_bytes(MAX_TEXTURE_WIDTH + 1, 4)).unwrap();
        assert!(load_stored_image(&root, "backgrounds/too-big.png").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn jpeg_import_load_and_extension_mismatch() {
        let root = temp_root("jpeg");
        let src = root.join("source.jpg");
        fs::write(&src, tiny_jpeg()).unwrap();
        let (rel, data) = process_local_image(&src, &root).unwrap();
        assert_eq!(data.resolution(), [8, 6]);
        assert_eq!(load_stored_image(&root, &rel).unwrap().resolution(), [8, 6]);

        let disguised = root.join("disguised.jpg");
        fs::write(&disguised, tiny_png()).unwrap();
        assert!(process_local_image(&disguised, &root).err().is_some());
        fs::write(root.join("backgrounds/misnamed.jpg"), tiny_png()).unwrap();
        assert!(load_stored_image(&root, "backgrounds/misnamed.jpg").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn atomic_write_reuses_identical_content_and_never_deletes_on_conflict() {
        let root = temp_root("atomic-write");
        let bg = root.join("backgrounds");
        fs::create_dir_all(&bg).unwrap();
        let bytes = tiny_png();
        atomic_write(&bg, "bg_fixed.png", &bytes).unwrap();
        assert_eq!(fs::read(bg.join("bg_fixed.png")).unwrap(), bytes);
        // 内容寻址文件相同有界字节直接复用，不做删除/替换。
        atomic_write(&bg, "bg_fixed.png", &bytes).unwrap();
        assert_eq!(fs::read(bg.join("bg_fixed.png")).unwrap(), bytes);
        // 冲突（如哈希碰撞或文件损坏）安全失败，绝不先删目标。
        assert!(atomic_write(&bg, "bg_fixed.png", b"other-bytes").is_err());
        assert_eq!(fs::read(bg.join("bg_fixed.png")).unwrap(), bytes);
        assert!(atomic_write(&bg, "bg_fixed.png", &[b'x'; (MAX_IMAGE_BYTES + 1) as usize]).is_err());
        assert_eq!(fs::read(bg.join("bg_fixed.png")).unwrap(), bytes);
        let leftovers: Vec<_> = fs::read_dir(&bg)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_backgrounds_parent_outside_is_rejected_without_writing() {
        use std::os::unix::fs::symlink;
        let root = temp_root("symlink-parent");
        let outside = temp_root("symlink-outside");
        symlink(&outside, root.join("backgrounds")).unwrap();
        let src = root.join("source.png");
        fs::write(&src, tiny_png()).unwrap();
        let err = process_local_image(&src, &root).err().expect("必须拒绝越界父目录");
        assert!(!err.contains(&outside.to_string_lossy().into_owned()), "路径泄露: {err}");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "不得向越界目录写入任何文件");
        assert!(load_stored_image(&root, "backgrounds/anything.png").is_err());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_source_and_target_are_rejected() {
        use std::os::unix::fs::symlink;
        let root = temp_root("symlink-file");
        let outside = temp_root("symlink-file-outside");
        let real = outside.join("real.png");
        fs::write(&real, tiny_png()).unwrap();
        let linked = root.join("linked.png");
        symlink(&real, &linked).unwrap();
        assert!(validate_local_image(&linked).is_err());
        assert!(process_local_image(&linked, &root).err().is_some());
        let bg = root.join("backgrounds");
        fs::create_dir_all(&bg).unwrap();
        symlink(&real, bg.join("bg_link.png")).unwrap();
        assert!(load_stored_image(&root, "backgrounds/bg_link.png").is_err());
        assert!(atomic_write(&bg, "bg_link.png", &tiny_png()).is_err());
        assert_eq!(fs::read(&real).unwrap(), tiny_png());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn paint_user_background_no_panic() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0)));
        let p = theme::for_mode(ThemeMode::Dark);
        let mut out = ctx.run_ui(input, |ui| {
            let rect = Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0));
            paint_user_background(ui.painter(), rect, None, &p);
            let handle = ui.ctx().load_texture(
                "test-bg",
                tiny_image_data(),
                egui::TextureOptions::default(),
            );
            paint_user_background(ui.painter(), rect, Some((&handle, 1.2, 0.8)), &p);
            paint_user_background(ui.painter(), rect, Some((&handle, 0.4, 0.0)), &p);
        });
        out.textures_delta.clear();
    }

    fn tiny_image_data() -> ImageData {
        ImageData::Color(std::sync::Arc::new(egui::ColorImage::from_rgba_unmultiplied(
            [4, 3],
            &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
              0, 0, 0, 255, 255, 255, 0, 255, 0, 255, 255, 255, 128, 128, 128, 255,
              10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255],
        )))
    }
}
