//! 跨平台智能读取 type-2 AppImage 的应用图标。
//!
//! AppImage 是 ELF runtime + SquashFS；复用 `archive::open_appimage_squashfs`
//! 的修正偏移（绕开 `appimage-rs` 对含 `SHT_NOBITS` 段 ELF 的偏移误判），
//! 用 `backhand` 纯 Rust 一次遍历节点树，按优先级挑出真实应用图标：
//! 1. `.DirIcon` 及其符号链接链指向的 PNG/SVG；
//! 2. 根目录 `*.desktop` 的 `Icon=` 名字在包内匹配同名 PNG/SVG/ICO/XPM；
//! 3. 包内任意 PNG/SVG 兜底。
//! 位图交 `image`，矢量交给 `resvg` 等比光栅化，不依赖 `unsquashfs`、FUSE 或
//! `appimage-rs` 的按模式解包（Windows 上符号链接解包是空操作，统一走本实现）。

use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path};

use backhand::{FilesystemReader, InnerNode, Node, SquashfsFileReader};

use super::archive::open_appimage_squashfs;

/// 单个图标字节上限：避免异常大的位图占满内存。
const MAX_ICON_BYTES: u64 = 8 * 1024 * 1024;

/// 把图标字节解码成 RGBA8：位图交给 `image`（含 gzip 压缩的 SVGZ），矢量交给 `resvg`。
pub(crate) fn decode_icon(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    // SVGZ 是 gzip 压缩的 SVG，先解压再光栅化。
    if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut plain = Vec::new();
        if flate2::read::GzDecoder::new(bytes).read_to_end(&mut plain).is_ok() {
            if let Some(rgba) = svg_rgba(&plain) {
                return Some(rgba);
            }
        }
    }
    if let Ok(img) = image::load_from_memory(bytes) {
        let img = img.to_rgba8();
        let (w, h) = img.dimensions();
        return Some((img.into_raw(), w, h));
    }
    svg_rgba(bytes).or_else(|| decode_xpm(bytes))
}

/// 轻量 XPM3 解码：系统图标主题（尤其老发行版与 pixmaps）仍有大量 `.xpm` 图标，
/// `image` 不支持该格式。解析 C 字符串数组里的头部、颜色表与像素行，输出 RGBA8。
fn decode_xpm(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let text = std::str::from_utf8(bytes).ok()?;
    if !text.contains("XPM") {
        return None;
    }
    // 每个 C 字符串一行，取引号内的字面内容；注释与普通 C 语法行忽略。
    let lines: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split_once('"').and_then(|(_, rest)| rest.rsplit_once('"').map(|(s, _)| s)))
        .collect();
    let header = lines.first()?.split_whitespace().collect::<Vec<_>>();
    if header.len() < 4 {
        return None;
    }
    let w: u32 = header[0].parse().ok()?;
    let h: u32 = header[1].parse().ok()?;
    let colors: usize = header[2].parse().ok()?;
    let cpp: usize = header[3].parse().ok()?;
    if w == 0 || h == 0 || w > 512 || h > 512 || colors == 0 || colors > 4096 || cpp == 0 || cpp > 4 {
        return None;
    }
    if lines.len() < 1 + colors + h as usize {
        return None;
    }
    let mut palette: HashMap<Vec<u8>, [u8; 4]> = HashMap::new();
    for line in &lines[1..1 + colors] {
        let trimmed = line.trim_start();
        if trimmed.len() < cpp + 2 {
            continue;
        }
        let chars = trimmed.as_bytes()[..cpp].to_vec();
        let rest = std::str::from_utf8(&trimmed.as_bytes()[cpp..]).ok()?;
        let mut parts = rest.split_whitespace();
        if parts.next() != Some("c") {
            continue;
        }
        if let Some(rgba) = parts.next().and_then(parse_xpm_color) {
            palette.insert(chars, rgba);
        }
    }
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for (row, line) in lines[1 + colors..1 + colors + h as usize].iter().enumerate() {
        if line.len() < (w as usize) * cpp {
            return None;
        }
        let bytes = line.as_bytes();
        for col in 0..w as usize {
            let key = &bytes[col * cpp..(col + 1) * cpp];
            let rgba = palette.get(key).copied().unwrap_or([0, 0, 0, 0]);
            let off = (row * w as usize + col) * 4;
            out[off..off + 4].copy_from_slice(&rgba);
        }
    }
    Some((out, w, h))
}

fn parse_xpm_color(s: &str) -> Option<[u8; 4]> {
    if s.eq_ignore_ascii_case("none") {
        return Some([0, 0, 0, 0]);
    }
    let hex = s.strip_prefix('#')?;
    let parse = |h: &str| u8::from_str_radix(h, 16).ok();
    match hex.len() {
        3 => {
            let r = parse(&hex[0..1])? * 17;
            let g = parse(&hex[1..2])? * 17;
            let b = parse(&hex[2..3])? * 17;
            Some([r, g, b, 255])
        }
        6 => Some([parse(&hex[0..2])?, parse(&hex[2..4])?, parse(&hex[4..6])?, 255]),
        8 => Some([
            parse(&hex[0..2])?,
            parse(&hex[2..4])?,
            parse(&hex[4..6])?,
            parse(&hex[6..8])?,
        ]),
        _ => None,
    }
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

/// 归一化 SquashFS 内路径：去掉前导 `/`，折叠 `.` 与 `..`，统一用 `/` 分隔。
fn normalize(path: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => { parts.pop(); }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    parts.join("/")
}

/// 解析符号链接目标：绝对路径相对 SquashFS 根，相对路径相对链接所在目录。
fn resolve_link(cur: &str, link: &Path) -> String {
    if link.is_absolute() {
        normalize(link)
    } else {
        let parent = cur.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        normalize(&Path::new(parent).join(link))
    }
}

/// 跟随符号链接链（最多 6 层）找到最终文件节点。
fn follow<'a>(
    nodes: &HashMap<String, &'a Node<SquashfsFileReader>>,
    start: &str,
) -> Option<&'a Node<SquashfsFileReader>> {
    let mut cur = start.to_string();
    for _ in 0..6 {
        let node = nodes.get(cur.as_str())?;
        match &node.inner {
            InnerNode::Symlink(sym) => cur = resolve_link(&cur, &sym.link),
            InnerNode::File(_) => return Some(node),
            _ => return None,
        }
    }
    None
}

fn read_file(fs: &FilesystemReader, node: &Node<SquashfsFileReader>) -> Option<(Vec<u8>, u32, u32)> {
    let InnerNode::File(f) = &node.inner else { return None };
    if f.file_len() as u64 > MAX_ICON_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    fs.file(f).reader().take(MAX_ICON_BYTES).read_to_end(&mut bytes).ok()?;
    decode_icon(&bytes)
}

/// 解析 `Icon=` 值里的图标名（去掉路径与扩展名，得到 stem）。
fn icon_stem(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next()?;
    let stem = base.rsplit_once('.').map(|(n, _)| n).unwrap_or(base);
    (!stem.is_empty()).then(|| stem.to_string())
}

/// 从 `[Desktop Entry]` 主段取 `Icon=`（跳过后续 Action 子段）。
fn desktop_icon(text: &str) -> Option<String> {
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if in_entry {
            if let Some(icon) = line.strip_prefix("Icon=").map(str::trim) {
                if !icon.is_empty() {
                    return Some(icon.to_string());
                }
            }
        }
    }
    None
}

fn is_icon_file(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".png") || lower.ends_with(".svg") || lower.ends_with(".svgz")
        || lower.ends_with(".ico") || lower.ends_with(".xpm")
}

/// 同名候选的打分：优先 PNG、优先 `apps/` 目录、优先接近 128px 的尺寸。
fn icon_score(path: &str) -> u64 {
    let lower = path.to_ascii_lowercase();
    let mut score = if lower.ends_with(".png") { 500 } else { 0 };
    if lower.contains("/apps/") {
        score += 1000;
    }
    for part in lower.split('/') {
        let Some((w, h)) = part.split_once('x') else { continue };
        let Ok(size) = w.parse::<u64>() else { continue };
        if h.split('@').next().unwrap_or(h).parse::<u64>().is_err() {
            continue;
        }
        score += 200_u64.saturating_sub(size.abs_diff(128));
    }
    score
}

/// 智能提取 AppImage 的应用图标 RGBA；失败返回 `None`，由调用方回退矢量字形。
pub(crate) fn rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let fs = open_appimage_squashfs(path).ok()?;
    let mut nodes: HashMap<String, &Node<SquashfsFileReader>> = HashMap::new();
    for node in fs.files() {
        nodes.insert(normalize(&node.fullpath), node);
    }

    // 1. `.DirIcon` 符号链接链：AppImage 规范的标准入口（如 Rebased 的
    //    `.DirIcon -> rebased.png -> usr/bin/idea.png`）。
    if let Some(rgba) = follow(&nodes, ".DirIcon").and_then(|n| read_file(&fs, n)) {
        return Some(rgba);
    }

    // 2. `*.desktop` 的 `Icon=` 名字匹配：`.DirIcon` 缺失或指向悬空链时按图标名找。
    let mut wanted: Vec<String> = Vec::new();
    for (p, node) in &nodes {
        if !p.ends_with(".desktop") {
            continue;
        }
        let InnerNode::File(f) = &node.inner else { continue };
        if f.file_len() > 256 * 1024 {
            continue;
        }
        let mut text = String::new();
        if fs.file(f).reader().take(256 * 1024).read_to_string(&mut text).is_ok() {
            if let Some(stem) = desktop_icon(&text).and_then(|n| icon_stem(&n)) {
                if !wanted.iter().any(|w| w.eq_ignore_ascii_case(&stem)) {
                    wanted.push(stem);
                }
            }
        }
    }
    let mut best: Option<(u64, (Vec<u8>, u32, u32))> = None;
    for (p, node) in &nodes {
        if !is_icon_file(p) {
            continue;
        }
        let stem = p.rsplit('/').next().unwrap_or(p);
        let stem = stem.rsplit_once('.').map(|(n, _)| n).unwrap_or(stem);
        if !wanted.iter().any(|w| w.eq_ignore_ascii_case(stem)) {
            continue;
        }
        let target = follow(&nodes, p).unwrap_or(node);
        if let Some(rgba) = read_file(&fs, target) {
            let score = icon_score(p);
            if best.as_ref().is_none_or(|(top, _)| score > *top) {
                best = Some((score, rgba));
            }
        }
    }
    if let Some((_, rgba)) = best {
        return Some(rgba);
    }

    // 3. 兜底：包内任意可解码 PNG/SVG，按打分选最优。
    let mut fallback: Option<(u64, (Vec<u8>, u32, u32))> = None;
    for (p, node) in &nodes {
        if !is_icon_file(p) {
            continue;
        }
        if let Some(rgba) = read_file(&fs, node) {
            let score = icon_score(p);
            if fallback.as_ref().is_none_or(|(top, _)| score > *top) {
                fallback = Some((score, rgba));
            }
        }
    }
    fallback.map(|(_, rgba)| rgba)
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

    #[test]
    fn xpm_icon_is_decoded_to_rgba() {
        let xpm = br#"/* XPM */
static char * icon_xpm[] = {
"2 1 2 1",
"a c #ff0000",
". c None",
"a.",
};
"#;
        let (px, w, h) = decode_icon(xpm).expect("XPM 图标应能解码");
        assert_eq!((w, h), (2, 1));
        assert_eq!(&px[0..4], &[255, 0, 0, 255]);
        assert_eq!(&px[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn normalize_and_resolve_link_traverse_symlink_chains() {
        assert_eq!(normalize(Path::new("/usr/bin/../share/icons/a.png")), "usr/share/icons/a.png");
        assert_eq!(resolve_link(".DirIcon", Path::new("rebased.png")), "rebased.png");
        assert_eq!(resolve_link("rebased.png", Path::new("usr/bin/idea.png")), "usr/bin/idea.png");
        assert_eq!(resolve_link("usr/bin/x.png", Path::new("../share/icon.png")), "usr/share/icon.png");
    }

    #[test]
    fn desktop_icon_reads_only_main_entry() {
        let text = "[Desktop Entry]\nName=Rebased\nIcon=rebased\n\n[Desktop Action New]\nIcon=other\n";
        assert_eq!(desktop_icon(text).as_deref(), Some("rebased"));
        assert_eq!(icon_stem("rebased").as_deref(), Some("rebased"));
        assert_eq!(icon_stem("usr/share/icons/hicolor/128x128/apps/rebased.png").as_deref(), Some("rebased"));
    }

    #[test]
    fn rebased_appimage_shows_real_icon() {
        // 回归：Rebased.AppImage 的 ELF 含 SHT_NOBITS 段，appimage-rs 的 offset 会越过
        // SquashFS，导致 .DirIcon 解包失败、回退通用终端矢量图标。
        let path = Path::new("/opt/Rebased.AppImage");
        if !path.exists() {
            return;
        }
        // `.DirIcon -> rebased.png -> usr/bin/idea.png` 是 128×128 的 JetBrains 图标。
        let (px, w, h) = rgba(path).expect("应从包内提取 JetBrains Rebased 的真实图标");
        assert_eq!((w, h), (128, 128));
        assert_eq!(px.len(), (w as usize) * (h as usize) * 4);
    }
}
