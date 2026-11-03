//! Win11 观感的尺寸、配色与文本层级。

use compose::layout::{TextStyle, measure_text_with_measurer};
use compose::material::ColorScheme;
use compose::prelude::Color;

// ── 尺寸 ──
pub const TAB_STRIP_H: f32 = 40.0;
pub const TOOLBAR_H: f32 = 46.0;
pub const ADDR_H: f32 = 40.0;
pub const HEADER_H: f32 = 31.0;
pub const ROW_H: f32 = 29.0;
pub const STATUS_H: f32 = 26.0;
pub const SIDEBAR_W: f32 = 210.0;
pub const SIDE_ITEM_H: f32 = 31.0;
pub const PREVIEW_W: f32 = 300.0;
/// 标签页固定宽度（LazyRow 需要常量行宽）。
pub const TAB_W: f32 = 200.0;

/// 详细信息视图的列宽（名称列吃剩余宽度）。
pub const COL_DATE_W: f32 = 148.0;
pub const COL_TYPE_W: f32 = 116.0;
pub const COL_SIZE_W: f32 = 104.0;
/// 名称列文字起点：行左内边距 + 图标 + 间距。
pub const NAME_X: f32 = 38.0;
pub const ROW_PAD_R: f32 = 14.0;
/// 重命名编辑框需要让开的右侧列宽。
pub const RENAME_RIGHT: f32 = COL_DATE_W + COL_TYPE_W + COL_SIZE_W + ROW_PAD_R;

pub const R_TAB: f32 = 7.0;
pub const R_FIELD: f32 = 5.0;
pub const R_CARD: f32 = 7.0;

pub fn accent(dark: bool) -> Color {
    if dark { Color::hex(0x4CC2FF) } else { Color::hex(0x0067C4) }
}

/// 把 M3 预设调成 Win11 的浅灰蓝配色；保留字段结构，控件默认色仍可用。
pub fn scheme(dark: bool) -> ColorScheme {
    let mut s = if dark { ColorScheme::dark() } else { ColorScheme::light() };
    s.primary = accent(dark);
    s.on_primary = if dark { Color::hex(0x000000) } else { Color::WHITE };
    s.Surface = if dark { Color::hex(0x202124) } else { Color::hex(0xFFFFFF) };
    s.on_surface = if dark { Color::hex(0xF3F3F3) } else { Color::hex(0x1B1B1B) };
    s.on_surface_variant = if dark { Color::hex(0xBDBDBD) } else { Color::hex(0x606060) };
    s.surface_container = if dark { Color::hex(0x2B2C2F) } else { Color::hex(0xF3F3F3) };
    s.surface_container_low = if dark { Color::hex(0x26272A) } else { Color::hex(0xFAFAFA) };
    s.surface_container_lowest = if dark { Color::hex(0x1F2023) } else { Color::WHITE };
    s.surface_container_high = if dark { Color::hex(0x333438) } else { Color::hex(0xEDEDED) };
    s.surface_container_highest = if dark { Color::hex(0x3C3D41) } else { Color::hex(0xE5E5E5) };
    s.outline_variant = if dark { Color::hex(0x3F4145) } else { Color::hex(0xE3E3E3) };
    s.secondary_container = if dark { Color::hex(0x2F3E51) } else { Color::hex(0xE5F1FB) };
    s
}

/// 条带（标签栏 / 工具栏 / 地址栏）底色，比正文略灰。
pub fn strip(dark: bool) -> Color {
    if dark { Color::hex(0x27282B) } else { Color::hex(0xF3F3F3) }
}

/// 侧栏底色（Win11 侧栏与正文同白，靠分隔线区分）。
pub fn sidebar_bg(dark: bool) -> Color {
    if dark { Color::hex(0x202124) } else { Color::hex(0xF7F7F7) }
}

pub fn hover(dark: bool) -> Color {
    if dark { Color::rgba(1.0, 1.0, 1.0, 0.06) } else { Color::rgba(0.0, 0.0, 0.0, 0.037) }
}

/// 键盘焦点行的描边色。
pub fn focus_ring(dark: bool) -> Color {
    if dark { Color::rgba(1.0, 1.0, 1.0, 0.42) } else { Color::rgba(0.0, 0.0, 0.0, 0.4) }
}

/// 选中行底色：窗口内焦点态用淡蓝，无焦点时用中性灰（Win11 语义）。
pub fn selected(focused: bool, dark: bool) -> Color {
    if focused {
        if dark { Color::hex(0x343941) } else { Color::hex(0xE5F1FB) }
    } else if dark {
        Color::hex(0x2D2E31)
    } else {
        Color::hex(0xF0F0F0)
    }
}

/// 橡皮筋框选：半透明主题色填充 + 一圈细边（Win11 同款）。
pub fn band(dark: bool) -> Color {
    if dark { Color::rgba(0.42, 0.62, 0.94, 0.18) } else { Color::rgba(0.24, 0.49, 0.86, 0.12) }
}

pub fn band_edge(dark: bool) -> Color {
    if dark { Color::rgba(0.62, 0.78, 1.0, 0.75) } else { Color::rgba(0.36, 0.54, 0.84, 0.85) }
}

// ── 文本层级 ──
pub fn body(c: Color) -> TextStyle {
    TextStyle::new().size(13.0).color(c)
}

pub fn body_bold(c: Color) -> TextStyle {
    TextStyle::new().size(13.0).weight(600).color(c)
}

pub fn caption(c: Color) -> TextStyle {
    TextStyle::new().size(12.0).color(c)
}

pub fn subtitle(c: Color) -> TextStyle {
    TextStyle::new().size(14.0).weight(600).color(c)
}

pub fn mono(c: Color) -> TextStyle {
    TextStyle::new().size(12.0).family("monospace").color(c)
}

/// 单行截断加省略号 —— 引擎的 `draw_text` 只做折行，固定行高的列表必须自己裁字。
pub fn ellipsize(text: &str, style: &TextStyle, max_w: f32) -> String {
    if max_w <= 1.0 || text.is_empty() {
        return text.to_string();
    }
    let full = measure_text_with_measurer(text, style).0;
    if full <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand = format!("{}…", chars[..mid].iter().collect::<String>());
        if measure_text_with_measurer(&cand, style).0 <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    format!("{}…", chars[..lo].iter().collect::<String>())
}

/// 文本像素宽度（居中/右对齐与截断都要先量一下）。
pub fn text_width(text: &str, style: &TextStyle) -> f32 {
    measure_text_with_measurer(text, style).0
}

/// 文本行高（未显式设置时按字号的 1.35 估）。
pub fn line_height(style: &TextStyle) -> f32 {
    let th = style.size;
    style.line_height.unwrap_or(th * 1.35)
}
