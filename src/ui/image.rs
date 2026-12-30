//! 轻量位图缓存：material3 没有 Image 控件，缩略图/预览走 rustmp runtime 的
//! image_cache + DrawCmd::Image，并按路径缓存解码结果，避免每帧重解码。
//! 动图（gif / 动画 webp）缓存全部帧与延时，由帧泵按时间推进纹理。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rustmp::animation::driver::requestAnimFrames;
use rustmp::runtime::prelude::currentComposer;
use rustmp::runtime::runtime::{Color, DrawCmd, image_cache};

use crate::fs::image_decode::{self, DecodedFrame};
use crate::state::MainLazy;

struct CachedImage {
    frames: Vec<DecodedFrame>,
    id: u64,
    width: u32,
    height: u32,
    frame_idx: usize,
    started: Instant,
}

static IDS: MainLazy<RefCell<HashMap<PathBuf, CachedImage>>> =
    MainLazy::new(|| RefCell::new(HashMap::new()));

fn upload(frame: &DecodedFrame, width: u32, height: u32) -> u64 {
    let id = image_cache::nextImageId();
    image_cache::submitDecoded(id, frame.rgba.clone(), width, height);
    id
}

/// 首次解码并缓存，上传第 0 帧；返回当前帧的纹理与尺寸。
fn image_slot(path: &Path) -> Option<(u64, u32, u32)> {
    if let Some(slot) = IDS.with(|m| m.borrow().get(path).map(|c| (c.id, c.width, c.height))) {
        return Some(slot);
    }
    let decoded = image_decode::decode(path)?;
    let id = upload(&decoded.frames[0], decoded.width, decoded.height);
    let slot = (id, decoded.width, decoded.height);
    let cached = CachedImage {
        frames: decoded.frames,
        id,
        width: decoded.width,
        height: decoded.height,
        frame_idx: 0,
        started: Instant::now(),
    };
    IDS.with(|m| m.borrow_mut().insert(path.to_path_buf(), cached));
    Some(slot)
}

/// 按主题色给 RGBA 图标染色：保留原图明暗层次（高光/折角阴影）与 alpha，
/// 只把色相替换为主题色，透明像素仍透明。
pub fn tint_rgba(rgba: &[u8], color: Color) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        let a = px[3];
        if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let lum = (0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32) / 255.0;
        let k = 0.42 + 0.95 * lum;
        let ch = |v: f32| (v * k * 255.0).round().clamp(0.0, 255.0) as u8;
        out.extend_from_slice(&[ch(color[0]), ch(color[1]), ch(color[2]), a]);
    }
    out
}

fn tint_key(color: Color) -> u32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (q(color[0]) << 16) | (q(color[1]) << 8) | q(color[2])
}

/// 当前主题色对应的染色纹理缓存；切换主题时释放旧色纹理，避免显存累积。
struct TintCache {
    color: u32,
    ids: HashMap<u64, (u64, u32, u32)>,
}

static TINTED: MainLazy<RefCell<TintCache>> = MainLazy::new(|| {
    RefCell::new(TintCache { color: u32::MAX, ids: HashMap::new() })
});

/// 取（或生成）按 `color` 染色后的纹理 id 与尺寸。
fn tinted_icon(id: u64, color: Color) -> Option<(u64, u32, u32)> {
    let key = tint_key(color);
    let cached = TINTED.with(|m| {
        let mut cache = m.borrow_mut();
        if cache.color != key {
            for (tid, _, _) in cache.ids.values() {
                image_cache::dropImage(*tid);
            }
            cache.ids.clear();
            cache.color = key;
        }
        cache.ids.get(&id).copied()
    });
    if cached.is_some() {
        return cached;
    }
    let (rgba, w, h) = crate::fs::shell_icon::rgba(id)?;
    let tinted = tint_rgba(&rgba, color);
    let new_id = image_cache::nextImageId();
    image_cache::submitDecoded(new_id, tinted, w, h);
    TINTED.with(|m| m.borrow_mut().ids.insert(id, (new_id, w, h)));
    requestAnimFrames();
    Some((new_id, w, h))
}

/// 绘制按主题色染色的系统图标（目录专用）：保持 contain 与原比例；未就绪返回 false 回退矢量。
pub fn draw_icon_tinted_wh(
    icon: Option<(u64, u64)>,
    color: Color,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> bool {
    let Some((id, token)) = icon else { return false };
    if token == 0 {
        return false;
    }
    let Some((tid, iw, ih)) = tinted_icon(id, color) else { return false };
    let scale = (w / iw as f32).min(h / ih as f32);
    let dw = iw as f32 * scale;
    let dh = ih as f32 * scale;
    currentComposer().draw(DrawCmd::Image {
        x: x + (w - dw) / 2.0,
        y: y + (h - dh) / 2.0,
        width: dw,
        height: dh,
        image_id: tid,
    });
    true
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
    let Some((id, iw, ih)) = image_slot(path) else { return false };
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

/// 推进当前预览 / 快速查看中的动图帧；返回本帧是否切换了纹理（供帧泵触发重组）。
/// 活跃动图每帧调用 `requestAnimFrames()` 保持宿主泵帧，帧离开后自然停止。
pub fn tick_animation() -> bool {
    let mut active: Vec<PathBuf> = Vec::new();
    if let Some(p) = crate::state::preview_meta().and_then(|m| m.image) {
        active.push(p);
    }
    if let Some(p) = crate::state::quick_look_path() {
        active.push(p);
    }
    let mut switched = false;
    for path in active {
        // 尚未解码的先解码一次，确保首帧就能识别动图并开始推进。
        if image_slot(&path).is_none() {
            continue;
        }
        let animated = IDS.with(|m| m.borrow().get(&path).is_some_and(|c| c.frames.len() > 1));
        if !animated {
            continue;
        }
        rustmp::animation::driver::requestAnimFrames();
        let next = IDS.with(|m| {
            let borrow = m.borrow();
            let c = borrow.get(&path)?;
            let total: u64 = c.frames.iter().map(|f| f.delay_ms as u64).sum();
            if total == 0 { return None; }
            let mut t = c.started.elapsed().as_millis() as u64 % total;
            let mut idx_now = 0usize;
            for (i, f) in c.frames.iter().enumerate() {
                if t < f.delay_ms as u64 { idx_now = i; break; }
                t -= f.delay_ms as u64;
            }
            if idx_now == c.frame_idx { return None; }
            Some((idx_now, c.id, c.frames[idx_now].rgba.clone(), c.width, c.height))
        });
        if let Some((idx, old_id, rgba, width, height)) = next {
            let new_id = image_cache::nextImageId();
            image_cache::submitDecoded(new_id, rgba, width, height);
            image_cache::dropImage(old_id);
            IDS.with(|m| {
                if let Some(c) = m.borrow_mut().get_mut(&path) {
                    c.frame_idx = idx;
                    c.id = new_id;
                }
            });
            switched = true;
        }
    }
    switched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tint_rgba_keeps_alpha_and_shading_while_applying_theme_hue() {
        let purple = [0.48, 0.32, 0.78, 1.0];
        // 黄色文件夹的亮部、暗部与一个全透明像素。
        let src = [255, 220, 80, 255, 140, 110, 30, 200, 0, 0, 0, 0];
        let out = tint_rgba(&src, purple);
        assert_eq!(out.len(), src.len());
        assert_eq!(out[3], 255);
        assert_eq!(out[7], 200);
        assert_eq!(&out[8..12], &[0, 0, 0, 0]);
        // 色相跟随主题（紫：b > r > g），不再是黄色。
        assert!(out[2] > out[0] && out[0] > out[1]);
        assert!(out[6] > out[4] && out[4] > out[5]);
        // 保留原图明暗层次：亮部整体比暗部亮。
        assert!(out[2] > out[6]);
    }
}
