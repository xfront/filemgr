//! 主题色：基于 rustmp Material3 `ColorScheme`，保留应用的强调色切换。

use rustmp::material3::theme::{darkColorScheme, lightColorScheme};
use rustmp::material3::prelude::ColorScheme;
use rustmp::runtime::runtime::Color;

/// 强调色预设：`(名称, 浅色主色, 深色主色)`。
pub const THEMES: [(&str, Color, Color); 6] = [
    ("蓝", [0.20, 0.45, 0.85, 1.0], [0.55, 0.72, 1.0, 1.0]),
    ("紫", [0.48, 0.32, 0.78, 1.0], [0.76, 0.62, 1.0, 1.0]),
    ("青", [0.10, 0.60, 0.62, 1.0], [0.45, 0.85, 0.86, 1.0]),
    ("绿", [0.18, 0.60, 0.36, 1.0], [0.52, 0.86, 0.60, 1.0]),
    ("橙", [0.86, 0.48, 0.16, 1.0], [1.0, 0.72, 0.42, 1.0]),
    ("粉", [0.82, 0.32, 0.52, 1.0], [1.0, 0.62, 0.74, 1.0]),
];

pub fn scheme(dark: bool, theme_id: usize) -> ColorScheme {
    let mut c = if dark { darkColorScheme() } else { lightColorScheme() };
    let (_, light, deep) = THEMES[theme_id.min(THEMES.len() - 1)];
    c.primary = if dark { deep } else { light };
    c.primaryContainer = if dark {
        [c.primary[0] * 0.4, c.primary[1] * 0.4, c.primary[2] * 0.4, 1.0]
    } else {
        [c.primary[0] * 0.75 + 0.25, c.primary[1] * 0.75 + 0.25, c.primary[2] * 0.75 + 0.25, 1.0]
    };
    c
}
