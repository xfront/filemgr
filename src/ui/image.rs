//! 轻量位图缓存：material3 没有 Image 控件，缩略图/预览走 rustmp runtime 的
//! image_cache + DrawCmd::Image，并按路径缓存解码结果，避免每帧重解码。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rustmp::runtime::prelude::currentComposer;
use rustmp::runtime::runtime::{DrawCmd, image_cache};

use crate::state::MainLazy;

#[derive(Clone, Copy)]
struct CachedImage {
    id: u64,
    width: u32,
    height: u32,
}

static IDS: MainLazy<RefCell<HashMap<PathBuf, CachedImage>>> =
    MainLazy::new(|| RefCell::new(HashMap::new()));

fn image_id(path: &Path) -> Option<CachedImage> {
    if let Some(cached) = IDS.with(|m| m.borrow().get(path).copied()) {
        return Some(cached);
    }
    let decoded = image::open(path).ok()?.to_rgba8();
    let id = image_cache::nextImageId();
    image_cache::submitDecoded(id, decoded.as_raw().clone(), decoded.width(), decoded.height());
    let cached = CachedImage { id, width: decoded.width(), height: decoded.height() };
    IDS.with(|m| m.borrow_mut().insert(path.to_path_buf(), cached));
    Some(cached)
}

/// 绘制真实系统图标：`shell_icon` 的 `(id, token)` 在 token=1 且尺寸就绪时才画，
/// 按原始宽高 contain 到方形节点，避免非方形图标被拉伸。未就绪返回 false 让调用方回退矢量。
pub fn draw_icon(icon: Option<(u64, u64)>, x: f32, y: f32, size: f32) -> bool {
    draw_icon_wh(icon, x, y, size, size)
}

/// 非方形节点版本：等比 contain 到 `w×h` 区域，保持图标原始比例不拉伸。
pub fn draw_icon_wh(icon: Option<(u64, u64)>, x: f32, y: f32, w: f32, h: f32) -> bool {
    let Some((id, token)) = icon else { return false };
    if token == 0 {
        return false;
    }
    let Some((iw, ih)) = crate::fs::shell_icon::dimensions(id) else { return false };
    let scale = (w / iw as f32).min(h / ih as f32);
    let dw = iw as f32 * scale;
    let dh = ih as f32 * scale;
    currentComposer().draw(DrawCmd::Image {
        x: x + (w - dw) / 2.0,
        y: y + (h - dh) / 2.0,
        width: dw,
        height: dh,
        image_id: id,
    });
    true
}

/// 等比缩放并居中绘制；返回是否真的画了图。
pub fn draw_fit(path: &Path, x: f32, y: f32, w: f32, h: f32) -> bool {
    let Some(cached) = image_id(path) else { return false };
    let scale = (w / cached.width as f32).min(h / cached.height as f32);
    let dw = cached.width as f32 * scale;
    let dh = cached.height as f32 * scale;
    currentComposer().draw(DrawCmd::Image {
        x: x + (w - dw) / 2.0,
        y: y + (h - dh) / 2.0,
        width: dw,
        height: dh,
        image_id: cached.id,
    });
    true
}
