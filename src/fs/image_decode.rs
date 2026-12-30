//! 统一图片解码：位图（png/jpeg/gif/webp/bmp/ico/tiff）与矢量（svg/svgz）
//! 都产出 straight-alpha RGBA8 帧序列；动图（gif / 动画 webp）带每帧延时，
//! 供 `ui::image` 按时间逐帧播放。解码只依赖纯 Rust 库，不触碰 compose 状态。

use std::io::{Cursor, Read};
use std::path::Path;

use image::{AnimationDecoder, ImageDecoder};

/// 单帧 RGBA8 像素与显示时长（毫秒；静态图为 0）。
pub struct DecodedFrame {
    pub rgba: Vec<u8>,
    pub delay_ms: u32,
}

/// 解码结果：所有帧共享同一画布尺寸。
pub struct DecodedImage {
    pub frames: Vec<DecodedFrame>,
    pub width: u32,
    pub height: u32,
}

/// 单文件 / 单帧 / 动图总预算，避免异常大图占满内存。
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SIDE: u32 = 4096;
const MAX_FRAMES: usize = 240;
const MAX_ANIM_PIXELS: u64 = 32_000_000;
/// 过短或 0 延时的帧按此兜底，避免某些 GIF 瞬间播完。
const MIN_DELAY_MS: u32 = 20;
/// SVG 光栅化最长边范围：小矢量图至少 256px 保证预览清晰，大图缩到 1024 控内存。
const SVG_MIN_SIDE: f32 = 256.0;
const SVG_MAX_SIDE: f32 = 1024.0;

pub fn ext_of(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

/// 解码图片文件；任何失败返回 `None` 让调用方回退矢量图标。
pub fn decode(path: &Path) -> Option<DecodedImage> {
    if std::fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    match ext_of(path).as_str() {
        "svg" | "svgz" => decode_svg(&bytes),
        "gif" => decode_gif(&bytes),
        "webp" => decode_webp(&bytes),
        _ => decode_still(&bytes),
    }
}

fn valid_size(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE
}

fn still_frame(rgba: Vec<u8>, width: u32, height: u32) -> Option<DecodedImage> {
    if !valid_size(width, height) || rgba.len() != width as usize * height as usize * 4 {
        return None;
    }
    Some(DecodedImage {
        frames: vec![DecodedFrame { rgba, delay_ms: 0 }],
        width,
        height,
    })
}

fn decode_still(bytes: &[u8]) -> Option<DecodedImage> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    still_frame(img.into_raw(), w, h)
}

fn frame_delay(delay: image::Delay) -> u32 {
    let (n, d) = delay.numer_denom_ms();
    if d == 0 {
        MIN_DELAY_MS
    } else {
        (n / d).max(MIN_DELAY_MS)
    }
}

fn decode_gif(bytes: &[u8]) -> Option<DecodedImage> {
    let dec = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
    let (w, h) = dec.dimensions();
    if !valid_size(w, h) {
        return None;
    }
    let pixel_budget = MAX_ANIM_PIXELS / w as u64 / h as u64;
    let mut frames = Vec::new();
    for frame in dec.into_frames().take(MAX_FRAMES.min(pixel_budget.max(1) as usize)) {
        let frame = frame.ok()?;
        let delay_ms = frame_delay(frame.delay());
        let img = frame.into_buffer();
        if img.dimensions() != (w, h) {
            continue;
        }
        frames.push(DecodedFrame { rgba: img.into_raw(), delay_ms });
    }
    if frames.is_empty() {
        return None;
    }
    Some(DecodedImage { frames, width: w, height: h })
}

fn decode_webp(bytes: &[u8]) -> Option<DecodedImage> {
    let dec = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
    if !dec.has_animation() {
        return decode_still(bytes);
    }
    let (w, h) = dec.dimensions();
    if !valid_size(w, h) {
        return None;
    }
    let pixel_budget = MAX_ANIM_PIXELS / w as u64 / h as u64;
    let mut frames = Vec::new();
    for frame in dec.into_frames().take(MAX_FRAMES.min(pixel_budget.max(1) as usize)) {
        let frame = frame.ok()?;
        let delay_ms = frame_delay(frame.delay());
        let img = frame.into_buffer();
        if img.dimensions() != (w, h) {
            continue;
        }
        frames.push(DecodedFrame { rgba: img.into_raw(), delay_ms });
    }
    if frames.is_empty() {
        return None;
    }
    Some(DecodedImage { frames, width: w, height: h })
}

fn decode_svg(bytes: &[u8]) -> Option<DecodedImage> {
    use resvg::tiny_skia::{Pixmap, Transform};
    use resvg::usvg::{Options, Resolvers, Tree};

    // SVGZ 是 gzip 压缩的 SVG。
    let plain: Vec<u8>;
    let data = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(bytes).read_to_end(&mut out).ok()?;
        plain = out;
        plain.as_slice()
    } else {
        bytes
    };

    let tree = Tree::from_data(data, &Options::default(), &Resolvers::default()).ok()?;
    let size = tree.size();
    let (sw, sh) = (size.width(), size.height());
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    let longest = sw.max(sh);
    let target = longest.clamp(SVG_MIN_SIDE, SVG_MAX_SIDE);
    let scale = target / longest;
    let w = (sw * scale).round().max(1.0) as u32;
    let h = (sh * scale).round().max(1.0) as u32;
    if !valid_size(w, h) {
        return None;
    }
    let mut pixmap = Pixmap::new(w, h)?;
    resvg::render(&tree, Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    still_frame(pixmap.data().to_vec(), w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("filemgr_decode_{name}"));
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn decode_png_still() {
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]));
        let mut buf = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buf)
            .write_image(img.as_raw(), 3, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        let p = temp("still.png", &buf);
        let d = decode(&p).unwrap();
        assert_eq!((d.width, d.height), (3, 2));
        assert_eq!(d.frames.len(), 1);
        assert_eq!(d.frames[0].delay_ms, 0);
        assert_eq!(d.frames[0].rgba.len(), 3 * 2 * 4);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn decode_svg_to_rgba() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="red"/></svg>"#;
        let p = temp("vector.svg", svg);
        let d = decode(&p).unwrap();
        // 保持 2:1 宽高比，最长边落在 [256, 1024] 区间。
        assert_eq!(d.width, 256);
        assert_eq!(d.height, 128);
        assert_eq!(d.frames[0].rgba.len(), d.width as usize * d.height as usize * 4);
        // 中心像素应为不透明红色。
        let off = (64 * 256 + 128) * 4;
        assert!(d.frames[0].rgba[off] > 200 && d.frames[0].rgba[off + 3] == 255);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn decode_animated_gif_frames_and_delays() {
        let mut buf = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut buf);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite).unwrap();
            for c in [image::Rgba([255, 0, 0, 255]), image::Rgba([0, 0, 255, 255])] {
                let f = image::RgbaImage::from_pixel(2, 2, c);
                enc.encode_frame(image::Frame::from_parts(f, 0, 0, image::Delay::from_numer_denom_ms(50, 1)))
                    .unwrap();
            }
        }
        let p = temp("anim.gif", &buf);
        let d = decode(&p).unwrap();
        assert_eq!((d.width, d.height), (2, 2));
        assert_eq!(d.frames.len(), 2);
        assert!(d.frames.iter().all(|f| f.delay_ms >= 50));
        assert_ne!(d.frames[0].rgba, d.frames[1].rgba);
        std::fs::remove_file(p).unwrap();
    }
}
