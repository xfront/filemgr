//! 从 Debian 包内提取应用图标。
//!
//! `.deb` 是 ar 归档，真正的文件树在 `data.tar.*` 里。这里只做两件轻量的事：
//! 读 `usr/share/applications/*.desktop` 的 `Icon=` 值，再在
//! `usr/share/icons/hicolor/<size>/apps/` 与 `usr/share/pixmaps/` 下找同名 PNG/ICO。
//! 解码后的 RGBA 交给 `shell_icon` 提交到图像缓存；找不到就回退矢量字形。

use std::io::Read;
use std::path::Path;

use super::archive::{deb_data_tar, is_oversized_icon};

/// 归一化 tar 内路径：去掉根目录斜杠与 `./` 前缀，统一比较用。
fn normalize(name: &str) -> String {
    let mut s = name.trim_start_matches('/');
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s.trim_end_matches('/').to_string()
}

/// 解析 `Icon=`：去掉路径与扩展名，得到可用于匹配文件名的 stem。
fn desktop_icon(text: &str) -> Option<String> {
    let raw = text
        .lines()
        .find_map(|line| line.strip_prefix("Icon=").map(str::trim))?;
    let base = raw.rsplit('/').next()?;
    let stem = base.rsplit_once('.').map(|(n, _)| n).unwrap_or(base);
    (!stem.is_empty()).then(|| stem.to_string())
}

/// 是否位于图标目录且是可解码的位图。
fn is_icon_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let in_dir = lower.starts_with("usr/share/icons/") || lower.starts_with("usr/share/pixmaps/");
    in_dir && (lower.ends_with(".png") || lower.ends_with(".ico"))
}

/// 同名候选的排序分：优先 `apps/` 下的 PNG，再优先尺寸接近 128 的目录。
fn icon_score(name: &str) -> u64 {
    let lower = name.to_ascii_lowercase();
    let mut score = if lower.ends_with(".png") { 500 } else { 0 };
    if lower.contains("/apps/") {
        score += 1000;
    }
    for part in lower.split('/') {
        let Some((w, h)) = part.split_once('x') else {
            continue;
        };
        let Ok(size) = w.parse::<u64>() else {
            continue;
        };
        if h.split('@').next().unwrap_or(h).parse::<u64>().is_err() {
            continue;
        }
        // 128 是列表里最常见的尺寸；越接近越好，`@2` 目录不额外加分。
        score += 200_u64.saturating_sub(size.abs_diff(128));
    }
    score
}

/// 从 deb 包内提取图标 RGBA；失败返回 `None`，由调用方回退矢量字形。
pub(crate) fn rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    // 大包解包耗时且往往等不到回执，直接放弃：调用方会回退默认矢量字形。
    if is_oversized_icon(path) {
        return None;
    }
    let data = deb_data_tar(path).ok()?;
    let mut archive = tar::Archive::new(&data[..]);
    let mut wanted: Vec<String> = Vec::new();
    let mut candidates: Vec<(String, Vec<u8>)> = Vec::new();

    for entry in archive.entries().ok()? {
        let entry = entry.ok()?;
        if entry.header().entry_type().is_dir() {
            continue;
        }
        let name = normalize(&entry.path().ok()?.to_string_lossy());
        if name.ends_with(".desktop") {
            let mut text = String::new();
            if entry.take(256 * 1024).read_to_string(&mut text).is_ok() {
                if let Some(icon) = desktop_icon(&text) {
                    if !wanted.iter().any(|w| w.eq_ignore_ascii_case(&icon)) {
                        wanted.push(icon);
                    }
                }
            }
        } else if is_icon_file(&name) {
            let mut bytes = Vec::new();
            if entry.take(2 * 1024 * 1024).read_to_end(&mut bytes).is_ok() {
                candidates.push((name, bytes));
            }
            if candidates.len() >= 64 {
                break;
            }
        }
    }

    let mut best: Option<(u64, Vec<u8>)> = None;
    for (name, bytes) in candidates {
        let base = name.rsplit('/').next().unwrap_or(&name);
        let stem = base.rsplit_once('.').map(|(n, _)| n).unwrap_or(base);
        if !wanted.iter().any(|w| w.eq_ignore_ascii_case(stem)) {
            continue;
        }
        let score = icon_score(&name);
        if best.as_ref().is_none_or(|(top, _)| score > *top) {
            best = Some((score, bytes));
        }
    }

    let (_, bytes) = best?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_icon_strips_path_and_extension() {
        assert_eq!(desktop_icon("[Desktop Entry]\nIcon=/usr/share/icons/foo.png\n"), Some("foo".into()));
        assert_eq!(desktop_icon("Icon=bar\n"), Some("bar".into()));
        assert_eq!(desktop_icon("Name=No icon\n"), None);
    }

    #[test]
    fn icon_candidates_are_validated_and_scored() {
        assert!(is_icon_file("usr/share/icons/hicolor/48x48/apps/foo.png"));
        assert!(is_icon_file("usr/share/pixmaps/foo.ico"));
        assert!(!is_icon_file("usr/share/applications/foo.desktop"));
        let apps = icon_score("usr/share/icons/hicolor/128x128/apps/foo.png");
        let pixmaps = icon_score("usr/share/pixmaps/foo.png");
        assert!(apps > pixmaps, "apps 目录应优先于 pixmaps");
    }

    fn tiny_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([12, 34, 56, 255]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        cursor.into_inner()
    }

    fn ar_member(name: &str, data: &[u8], out: &mut Vec<u8>) {
        let mut header = [b' '; 60];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[16..28].copy_from_slice(b"0           ");
        header[28..34].copy_from_slice(b"0     ");
        header[34..40].copy_from_slice(b"0     ");
        header[40..48].copy_from_slice(b"100644  ");
        header[48..58].copy_from_slice(format!("{:<10}", data.len()).as_bytes());
        header[58..60].copy_from_slice(b"`\n");
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(b'\n');
        }
    }

    fn write_deb(path: &Path, names: &[(&str, Vec<u8>)]) {
        let mut tar_data = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_data);
            for (name, data) in names {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, name, data.as_slice()).unwrap();
            }
            builder.finish().unwrap();
        }
        let mut deb = b"!<arch>\n".to_vec();
        ar_member("debian-binary/", b"2.0\n", &mut deb);
        ar_member("data.tar/", &tar_data, &mut deb);
        std::fs::write(path, deb).unwrap();
    }

    #[test]
    fn deb_icon_extracts_desktop_png() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-deb-icon-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.deb");
        write_deb(
            &path,
            &[
                (
                    "usr/share/applications/sample.desktop",
                    b"[Desktop Entry]\nIcon=sample\n".to_vec(),
                ),
                (
                    "usr/share/icons/hicolor/48x48/apps/sample.png",
                    tiny_png(),
                ),
            ],
        );

        let got = rgba(&path).expect("应提取到包内图标");
        assert_eq!((got.1, got.2), (4, 4));
        assert_eq!(got.0.len(), 4 * 4 * 4);
        assert_eq!(&got.0[..4], &[12, 34, 56, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deb_icon_without_matching_desktop_returns_none() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-deb-icon-none-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plain.deb");
        write_deb(
            &path,
            &[
                (
                    "usr/share/applications/plain.desktop",
                    b"[Desktop Entry]\nIcon=other\n".to_vec(),
                ),
                (
                    "usr/share/icons/hicolor/48x48/apps/plain.png",
                    tiny_png(),
                ),
            ],
        );
        assert!(rgba(&path).is_none(), "名字不匹配时不应误取图标");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_deb_skips_icon_extraction() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-deb-icon-big-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("huge.deb");
        // 稀疏文件：metadata 报超限，但不真的占 100MB 磁盘。
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(101_000_000).unwrap();
        drop(file);

        assert!(super::super::archive::is_oversized_icon(&path));
        assert!(
            rgba(&path).is_none(),
            "大包应跳过解包，让调用方回退默认矢量图标"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
