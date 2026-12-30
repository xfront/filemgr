//! devicons 配色桥接：借用 devicons 的文件类型分类与品牌色增强现有矢量图标。
//! 图标形状仍由 `ui::icons` 的矢量绘制决定，不引入 NerdFont 字体。

use std::cell::RefCell;
use std::collections::HashMap;

use devicons::{FileIcon, Theme, icon_for_file};
use rustmp::runtime::runtime::Color;

use crate::state::MainLazy;

/// 品牌色缓存：`icon_for_file` 内部会 `is_dir()` 做一次 stat，按文件名缓存避免每帧重复。
static COLORS: MainLazy<RefCell<HashMap<String, Option<Color>>>> =
    MainLazy::new(|| RefCell::new(HashMap::new()));

/// 解析 `#rrggbb` 为 RGBA；devicons 的颜色表全是 7 位十六进制。
fn parse_hex(hex: &str) -> Option<Color> {
    let hex = hex.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0])
}

/// 文档色条上的标签是白字，过浅的品牌色需要压暗以保证可读性（保留色相）。
pub fn readable_badge(c: Color) -> Color {
    let max = c[0].max(c[1]).max(c[2]);
    if max > 0.72 && max > 0.0 {
        let k = 0.72 / max;
        [c[0] * k, c[1] * k, c[2] * k, c[3]]
    } else {
        c
    }
}

/// 按文件名（或扩展名）查 devicons 品牌色；未知类型返回 `None` 交由矢量图标用默认色。
/// 传文件名而非完整路径：`devicons` 会先按整名匹配（如 `Cargo.toml`、`Dockerfile`），
/// 再按扩展名匹配，能用到它的文件名分类表。
pub fn brand_color(name: &str) -> Option<Color> {
    if name.is_empty() {
        return None;
    }
    let key = name.to_ascii_lowercase();
    if let Some(hit) = COLORS.with(|m| m.borrow().get(&key).copied()) {
        return hit;
    }
    let fi = icon_for_file(key.as_str(), &Some(Theme::Dark));
    let hit = if fi == FileIcon::default() {
        None
    } else {
        parse_hex(fi.color)
    };
    COLORS.with(|m| {
        let mut map = m.borrow_mut();
        if map.len() < 2048 {
            map.insert(key, hit);
        }
    });
    hit
}

/// 按扩展名查品牌色（入口只有扩展名时用，如属性对话框）。
pub fn brand_color_of_ext(ext: &str) -> Option<Color> {
    brand_color(ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn brand_color_matches_devicons_palette() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let rust = brand_color("main.rs").unwrap();
        assert!(approx(rust[0], 0xde as f32 / 255.0));
        assert!(approx(rust[1], 0xa5 as f32 / 255.0));
        assert!(approx(rust[2], 0x84 as f32 / 255.0));
        let py = brand_color("app.py").unwrap();
        assert!(approx(py[0], 0xff as f32 / 255.0));
        assert!(approx(py[2], 0x03 as f32 / 255.0));
        // 文件名分类：package.json 命中整名配色而非 json 扩展名配色。
        assert_ne!(brand_color("package.json"), brand_color_of_ext("json"));
        assert_eq!(brand_color_of_ext("rs"), brand_color("main.rs"));
    }

    #[test]
    fn unknown_type_has_no_brand_color() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        assert_eq!(brand_color(""), None);
        assert_eq!(brand_color("some_file.zzzz_unknown_ext"), None);
    }

    #[test]
    fn readable_badge_darkens_bright_colors_and_preserves_hue() {
        let white = [1.0, 1.0, 1.0, 1.0];
        let dark = readable_badge(white);
        assert!(approx(dark[0], 0.72) && approx(dark[1], 0.72) && approx(dark[2], 0.72));
        let soft = [0.4, 0.6, 0.3, 1.0];
        assert_eq!(readable_badge(soft), soft);
    }
}
