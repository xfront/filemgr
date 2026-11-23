//! Win11 观感的尺寸、配色与文本层级。

use compose::layout::{TextStyle, measure_text_with_measurer};
use compose::material::{ColorScheme, theme_colors};
use compose::prelude::Color;

// ── 尺寸 ──
pub const TAB_STRIP_H: f32 = 40.0;
/// 自绘窗口按钮的宽度（最小化 / 最大化 / 关闭），和标签页同一行。
pub const CAPTION_W: f32 = 46.0;
pub const TOOLBAR_H: f32 = 46.0;
pub const ADDR_H: f32 = 40.0;
pub const HEADER_H: f32 = 31.0;
pub const ROW_H: f32 = 29.0;
pub const STATUS_H: f32 = 26.0;
pub const SIDEBAR_W: f32 = 210.0;
/// 文件视图内部内容的左右留白：行/列头/格子背景与外部容器仍满宽，只内缩图标和文字。
pub const VIEW_PAD_X: f32 = 12.0;
pub const SIDE_ITEM_H: f32 = 31.0;
pub const PREVIEW_W: f32 = 300.0;
/// 标签页固定宽度（LazyRow 需要常量行宽）。
pub const TAB_W: f32 = 200.0;

/// 详细信息视图的列宽（名称列吃剩余宽度）。
pub const COL_DATE_W: f32 = 148.0;
pub const COL_TYPE_W: f32 = 116.0;
pub const COL_PERM_W: f32 = 96.0;
pub const COL_OWNER_W: f32 = 104.0;
pub const COL_SIZE_W: f32 = 104.0;
/// 名称列文字起点：行左内边距 + 图标 + 间距。
pub const NAME_X: f32 = 20.0;
pub const ROW_PAD_R: f32 = 14.0;
/// 重命名编辑框需要让开的右侧列宽。
pub const RENAME_RIGHT: f32 =
    COL_DATE_W + COL_TYPE_W + COL_PERM_W + COL_OWNER_W + COL_SIZE_W + ROW_PAD_R;

pub const R_FIELD: f32 = 5.0;
pub const R_CARD: f32 = 7.0;

pub fn accent(_dark: bool) -> Color {
    theme_colors().primary
}

/// 可选主题：0 = Material 3 基线，1.. = Story 同款内置色板。
/// 下标即外部配置 `theme` 的值，和 `scheme_for` 的语义保持一致。
pub struct ThemeDef {
    pub name: &'static str,
    pub seed: Option<Color>,
}

pub const THEMES: &[ThemeDef] = &[
    ThemeDef {
        name: "Material 3",
        seed: None,
    },
    ThemeDef {
        name: "Violet",
        seed: Some(Color::hex(0x6750A4)),
    },
    ThemeDef {
        name: "Ocean",
        seed: Some(Color::hex(0x00639B)),
    },
    ThemeDef {
        name: "Forest",
        seed: Some(Color::hex(0x3E6837)),
    },
    ThemeDef {
        name: "Amber",
        seed: Some(Color::hex(0x8B5000)),
    },
    ThemeDef {
        name: "Rose",
        seed: Some(Color::hex(0x9A4058)),
    },
];

/// 与 `examples/story/shell.rs::scheme_for` 一一对应：基线主题不额外改色，
/// 其余用 `from_seed` 生成完整色板（面和容器色都会变，肉眼可见）。
pub fn scheme(dark: bool, id: usize) -> ColorScheme {
    match THEMES.get(id).and_then(|t| t.seed) {
        None => {
            if dark {
                ColorScheme::dark()
            } else {
                ColorScheme::light()
            }
        }
        Some(seed) => ColorScheme::from_seed(seed, dark),
    }
}

/// 条带底色：跟随主题容器色，不再是写死的 Win11 灰。
pub fn strip(_dark: bool) -> Color {
    theme_colors().surface_container
}

/// 侧栏底色：跟随主题低一级容器色。
pub fn sidebar_bg(_dark: bool) -> Color {
    theme_colors().surface_container_low
}

pub fn hover(dark: bool) -> Color {
    if dark {
        Color::rgba(1.0, 1.0, 1.0, 0.06)
    } else {
        Color::rgba(0.0, 0.0, 0.0, 0.04)
    }
}

/// 键盘焦点行的描边色。
pub fn focus_ring(dark: bool) -> Color {
    if dark {
        Color::rgba(1.0, 1.0, 1.0, 0.42)
    } else {
        Color::rgba(0.0, 0.0, 0.0, 0.4)
    }
}

/// 选中行底色：焦点态用主题 primary_container，无焦点用中性容器色。
pub fn selected(focused: bool, _dark: bool) -> Color {
    let c = theme_colors();
    if focused {
        c.primary_container
    } else {
        c.surface_container_high
    }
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
    let th = style.size.value();
    style.line_height.unwrap_or(th * 1.35)
}
