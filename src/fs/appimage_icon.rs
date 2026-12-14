//! 跨平台读取 type-2 AppImage 的应用图标。
//!
//! AppImage 是 ELF runtime + SquashFS；标准图标放在根目录 `.DirIcon`，
//! 通常是**指向包内 PNG/SVG 的符号链接**。只解包 `.DirIcon` 会拿到悬空链接，
//! 必须按链接目标再解包一次。`appimage-rs` 纯 Rust 解包，不依赖 `unsquashfs` 或 FUSE。

use std::path::Path;

use appimage::{AppImage, Temp};

#[cfg(windows)]
fn collect_files(root: &Path, depth: usize, out: &mut Vec<std::path::PathBuf>) {
    if depth > 6 {
        return;
    }
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_files(&path, depth + 1, out);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
}

/// Windows 上 `appimage-rs` 的符号链接解包是空操作，拿不到 `.DirIcon` 链。
/// 改为只解包 `.desktop` 与图标资源，按 `Icon=` 名字挑真实图标文件。
#[cfg(windows)]
fn windows_rgba(app: &AppImage) -> Option<(Vec<u8>, u32, u32)> {
    let desktops = app.unpack().matching("*.desktop").to(Temp).ok()?;
    let mut files = Vec::new();
    collect_files(desktops.as_ref(), 0, &mut files);
    let icon_name = files
        .iter()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("desktop"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("Icon=").map(str::trim))
                .map(str::to_owned)
        });

    for pattern in ["*.png", "*.svg", "*.svgz", "*.xpm"] {
        let payload = app.unpack().matching(pattern).to(Temp).ok()?;
        let mut files = Vec::new();
        collect_files(payload.as_ref(), 0, &mut files);
        let wanted = icon_name.as_deref().map(|name| {
            let base = name.rsplit(|c| c == '/' || c == '\\').next().unwrap_or(name);
            base.split_once('.').map_or(base, |(stem, _)| stem).to_lowercase()
        });
        let pick = files
            .iter()
            .find(|p| {
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    return false;
                };
                wanted.as_ref().is_some_and(|w| stem.to_lowercase() == *w)
            })
            .or_else(|| {
                files
                    .iter()
                    .find(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
            });
        if let Some(path) = pick {
            if let Ok(bytes) = std::fs::read(path) {
                if let Some(rgba) = decode_icon(&bytes) {
                    return Some(rgba);
                }
            }
        }
    }
    None
}

/// 把图标字节解码成 RGBA8：位图交给 `image`，矢量交给 `resvg`。
pub(crate) fn decode_icon(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if let Ok(img) = image::load_from_memory(bytes) {
        let img = img.to_rgba8();
        let (w, h) = img.dimensions();
        return Some((img.into_raw(), w, h));
    }
    svg_rgba(bytes)
}

fn svg_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    use resvg::tiny_skia::{Pixmap, Transform};
    use resvg::usvg::{Options, Resolvers, Tree};

    let tree = Tree::from_data(bytes, &Options::default(), &Resolvers::default()).ok()?;
    let size = tree.size();
    let (sw, sh) = (size.width(), size.height());
    if sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    // SVG 本身无损，统一缩到不超过 256px；保持原始宽高比。
    let scale = 256.0_f32.min(256.0 / sw).min(256.0 / sh);
    let w = (sw * scale).round().max(1.0) as u32;
    let h = (sh * scale).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(w, h)?;
    resvg::render(&tree, Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Some((pixmap.data().to_vec(), w, h))
}

/// 读取 AppImage 内 `.DirIcon`，解码成 RGBA8。失败返回 `None`。
pub(crate) fn rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let app = AppImage::open(path).ok()?;
    #[cfg(windows)]
    return windows_rgba(&app);
    #[cfg(not(windows))]
    {
        let scratch = app.unpack().matching(".DirIcon").to(Temp).ok()?;
        let dir_icon = scratch.join(".DirIcon");
        let bytes = if let Ok(mut target) = std::fs::read_link(&dir_icon) {
            // `.DirIcon` 常是链式符号链接（如 `.DirIcon -> app.png -> usr/share/icons/...`），
            // 每次只解包当前目标，最多跟 5 层，避免把整个 SquashFS 倒出来。
            let mut bytes = None;
            for _ in 0..5 {
                let pattern = target.to_string_lossy();
                let payload = app.unpack().matching(pattern.as_ref()).to(Temp).ok()?;
                let candidate = payload.join(&target);
                if let Ok(data) = std::fs::read(&candidate) {
                    bytes = Some(data);
                    break;
                }
                match std::fs::read_link(&candidate) {
                    Ok(next) => target = next,
                    Err(_) => return None,
                }
            }
            bytes?
        } else {
            std::fs::read(&dir_icon).ok()?
        };
        decode_icon(&bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_appimage_has_no_icon() {
        let path = std::env::temp_dir().join(format!(
            "filemgr-appimage-icon-not-image-{}.AppImage",
            std::process::id()
        ));
        std::fs::write(&path, b"not an AppImage").unwrap();
        assert!(rgba(&path).is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn svg_dir_icon_is_rasterized_with_aspect_ratio() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10" fill="#e53232"/></svg>"##;
        let (px, w, h) = decode_icon(svg).expect("SVG 图标应能解码");
        assert_eq!((w, h), (256, 128));
        assert_eq!(px.len(), (w as usize) * (h as usize) * 4);
        assert_eq!(&px[0..4], &[229, 50, 50, 255]);
    }
}
