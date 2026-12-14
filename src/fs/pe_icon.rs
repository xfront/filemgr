//! 跨平台读取 Windows PE（`.exe` / `.dll`）内嵌图标，统一给列表/预览用。
//!
//! 用 `pelite` 解析 PE 资源（不调 Windows API），自己宽容地解析 group icon：
//! pelite 的 `GroupIcon::new()` 要求 group 字节长度精确等于 `6 + count*14`，
//! 部分 exe（如极点五笔）尾部有多余字节会被它判失败，所以这里手动按头里的
//! count 读条目、允许多余尾部。取所有帧按面积降序逐个尝试解码，第一张成功的
//! 就是结果（兼顾 PNG 压缩帧和 BMP 帧）。PE 位数是文件固有的，必须分别试
//! pe64 / pe32（pelite 没有自动判别的通用入口）。

use std::path::Path;

use image::ImageFormat;
use pelite::image::RT_ICON;
use pelite::resources::{Name, Resources};

/// 单帧图标的元数据 + 原始图像数据（BMP DIB 或 PNG）。
struct Frame {
    width: u8,
    height: u8,
    color_count: u8,
    planes: u16,
    bit_count: u16,
    bytes: Vec<u8>,
}

/// 把一帧原始图像数据（PE 里的 `RT_ICON`）拼成标准单帧 ICO。
///
/// ICO 头：`ICONDIR(6) + ICONDIRENTRY(16)`，随后是图像数据；
/// `image` crate 能同时解码 BMP DIB 帧和 PNG 压缩帧。
fn single_frame_ico(frame: &Frame) -> Option<Vec<u8>> {
    let data_len = u32::try_from(frame.bytes.len()).ok()?;
    let offset = 6u32 + 16;
    let mut ico = Vec::with_capacity(22 + frame.bytes.len());
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    ico.extend_from_slice(&1u16.to_le_bytes()); // count
    ico.push(frame.width);
    ico.push(frame.height);
    ico.push(frame.color_count);
    ico.push(0); // reserved
    ico.extend_from_slice(&frame.planes.to_le_bytes());
    ico.extend_from_slice(&frame.bit_count.to_le_bytes());
    ico.extend_from_slice(&data_len.to_le_bytes());
    ico.extend_from_slice(&offset.to_le_bytes());
    ico.extend_from_slice(&frame.bytes);
    Some(ico)
}

/// 拼 ICO 并解码成 RGBA8。等宽 0 维度的 PNG 帧用 image 解出的实际尺寸为准。
fn decode_frame(frame: &Frame) -> Option<(Vec<u8>, u32, u32)> {
    let ico = single_frame_ico(frame)?;
    let img = image::load_from_memory_with_format(&ico, ImageFormat::Ico)
        .ok()?
        .to_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}

/// 按面积降序排帧（0 视作 256），同面积优先字节多的。
fn frame_area(frame: &Frame) -> u32 {
    let w = if frame.width == 0 { 256 } else { u32::from(frame.width) };
    let h = if frame.height == 0 { 256 } else { u32::from(frame.height) };
    w * h
}

/// 从 pelite 解析出的资源里收集所有图标帧，按面积降序逐个尝试解码。
fn rgba_from_resources(resources: Resources<'_>) -> Option<(Vec<u8>, u32, u32)> {
    let root = resources.root().ok()?;
    let group_dir = root.get_dir(Name::GROUP_ICON).ok()?;
    let mut frames = Vec::new();

    for de in group_dir.entries() {
        // group 资源字节：语言子目录里的第一份 data。
        let Some(bytes) = de
            .entry()
            .ok()
            .and_then(|e| e.dir())
            .and_then(|d| d.first_data().ok())
            .and_then(|x| x.bytes().ok())
        else {
            continue;
        };
        if bytes.len() < 6 {
            continue;
        }
        let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
        // 宽容：允许尾部有多余字节（部分 exe 的 group 资源比标准长度长）。
        if count == 0 || bytes.len() < 6 + count * 14 {
            continue;
        }
        for i in 0..count {
            let e = &bytes[6 + i * 14..6 + (i + 1) * 14];
            let n_id = u16::from_le_bytes([e[12], e[13]]);
            // 真正的图像数据在 RT_ICON/<id>/<lang> 下。
            let Some(image) = resources
                .find_resources(&[Name::Id(RT_ICON as u32), Name::Id(u32::from(n_id))])
                .ok()
                .and_then(|d| d.first_data().ok())
                .and_then(|x| x.bytes().ok())
            else {
                continue;
            };
            frames.push(Frame {
                width: e[0],
                height: e[1],
                color_count: e[2],
                planes: u16::from_le_bytes([e[4], e[5]]),
                bit_count: u16::from_le_bytes([e[6], e[7]]),
                bytes: image.to_vec(),
            });
        }
    }

    frames.sort_by(|a, b| {
        frame_area(b).cmp(&frame_area(a)).then_with(|| b.bytes.len().cmp(&a.bytes.len()))
    });
    frames.iter().find_map(decode_frame)
}

/// 分别按 64 位 / 32 位解析 PE，覆盖两种位数。
fn rgba_from_bytes(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    use pelite::pe32::{Pe as Pe32, PeFile as PeFile32};
    use pelite::pe64::{Pe as Pe64, PeFile as PeFile64};
    if let Ok(pe) = PeFile64::from_bytes(bytes) {
        if let Ok(res) = pe.resources() {
            if let Some(rgba) = rgba_from_resources(res) {
                return Some(rgba);
            }
        }
    }
    if let Ok(pe) = PeFile32::from_bytes(bytes) {
        if let Ok(res) = pe.resources() {
            if let Some(rgba) = rgba_from_resources(res) {
                return Some(rgba);
            }
        }
    }
    None
}

/// 读取 PE 文件内嵌图标，返回最大帧的 RGBA8。失败返回 `None`。
///
/// 用 mmap 而不是把整个文件读进内存：目录里可能有几百 MB 的安装包，
/// 全量 `fs::read` 会让打开目录卡住；mmap 只按需映射资源节所在的页。
pub(crate) fn rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let map = pelite::FileMap::open(path).ok()?;
    rgba_from_bytes(map.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_pe_file_has_no_icon() {
        let path = std::env::temp_dir().join(format!(
            "filemgr-pe-icon-not-pe-{}.bin",
            std::process::id()
        ));
        std::fs::write(&path, b"not a portable executable").unwrap();
        assert!(rgba(&path).is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn single_frame_ico_has_valid_header() {
        let frame = Frame {
            width: 64,
            height: 64,
            color_count: 0,
            planes: 1,
            bit_count: 32,
            bytes: vec![0x89, b'P', b'N', b'G'],
        };
        let ico = single_frame_ico(&frame).unwrap();
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(&ico[6..8], &[64, 64]);
        assert_eq!(u32::from_le_bytes([ico[14], ico[15], ico[16], ico[17]]), 4);
        assert_eq!(u32::from_le_bytes([ico[18], ico[19], ico[20], ico[21]]), 22);
        assert_eq!(&ico[22..], &frame.bytes[..]);
    }

    #[test]
    fn frame_area_treats_zero_as_256() {
        let big = Frame { width: 0, height: 0, color_count: 0, planes: 1, bit_count: 32, bytes: vec![] };
        let small = Frame { width: 48, height: 48, color_count: 0, planes: 1, bit_count: 32, bytes: vec![] };
        assert!(frame_area(&big) > frame_area(&small));
    }
}
