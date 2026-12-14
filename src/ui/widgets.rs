//! UI 基础件：全部包装 rustmp-material3 的高层控件，不直接发 DrawCmd。

use rustmp::material3::prelude::{
    Button, ButtonColors, Clickable, Divider, FilledButton, MaterialShape, Modifier,
    OutlinedButton, Surface, Text, TextStyle, currentColorScheme,
};
use rustmp::runtime::runtime::Color;

fn style(size: f32, color: Color) -> TextStyle {
    TextStyle {
        fontSize: size,
        lineHeight: size * 1.45,
        color: Some(color),
        ..TextStyle::default()
    }
}

pub fn text(s: &str, x: f32, y: f32, size: f32, color: Color) {
    Text(s.to_string(), x, y, style(size, color));
}

pub fn text_in(s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, color: Color) {
    let tw = s.chars().count() as f32 * size * 0.56;
    text(s, x + ((w - tw).max(0.0)) / 2.0, y + (h - size) / 2.0, size, color);
}

pub fn surface(x: f32, y: f32, w: f32, h: f32, color: Color, radius: f32) {
    if w > 0.0 && h > 0.0 {
        Surface(
            x,
            y,
            w,
            h,
            color,
            MaterialShape::Rounded(radius),
            None,
            0.0,
            || {},
        );
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32, color: Color) {
    surface(x, y, w, h, color, 0.0);
}

pub fn rrect(x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    surface(x, y, w, h, color, radius);
}

pub fn divider(x: f32, y: f32, w: f32) {
    Divider(x, y, w, 1.0, currentColorScheme().outline);
}

pub fn click(x: f32, y: f32, w: f32, h: f32, action: impl Fn() + 'static) {
    if w > 0.0 && h > 0.0 {
        Clickable(Modifier::new().click(action), x, y, w, h, || {});
    }
}

/// 带悬停观察的点击区：菜单父项用它实现「悬停展开子菜单」。
pub fn click_hover(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    action: impl Fn() + 'static,
    on_enter: impl Fn() + 'static,
) {
    if w > 0.0 && h > 0.0 {
        let modifier = Modifier::new().click(action).hoverable(true, on_enter, || {});
        Clickable(modifier, x, y, w, h, || {});
    }
}

pub fn button(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    primary: bool,
    enabled: bool,
    action: impl Fn() + 'static,
) {
    let modifier = Modifier::new().click(action);
    let source = rustmp::material3::prelude::mutableInteractionSourceOf();
    if primary {
        FilledButton(x, y, w, h, label.to_string(), enabled, source, modifier);
    } else {
        OutlinedButton(x, y, w, h, label.to_string(), enabled, source, modifier);
    }
}

/// 命令栏按钮：图标在上、文字在下，贴近 Win11 功能区。
/// 悬停时用主色容器高亮，禁用态灰化且不响应点击。
pub fn command_button(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    glyph: &str,
    label: &str,
    enabled: bool,
    action: impl Fn() + 'static,
) {
    let c = currentColorScheme();
    let hovered = enabled && {
        let (px, py) = crate::state::last_pointer();
        px >= x && px <= x + w && py >= y && py <= y + h
    };
    let (container, content) = if !enabled {
        (c.surface, c.outline)
    } else if hovered {
        (c.primaryContainer, c.onPrimaryContainer)
    } else {
        (c.surfaceVariant, c.onSurface)
    };
    let colors = ButtonColors::new(container, content, c.outline);
    let glyph = glyph.to_string();
    let label = label.to_string();
    let modifier = if enabled {
        Modifier::new().click(action)
    } else {
        Modifier::new()
    };
    Button(
        x,
        y,
        w,
        h,
        colors,
        MaterialShape::Rounded(6.0),
        true,
        rustmp::material3::prelude::mutableInteractionSourceOf(),
        modifier,
        move || {
            let gw = crate::ui::list::text_width(&glyph, 16.0);
            text(&glyph, x + (w - gw) / 2.0, y + 3.0, 16.0, content);
            text_in(&label, x, y + 24.0, w, h - 24.0, 10.0, content);
        },
    );
}

pub fn row_bg(x: f32, y: f32, w: f32, h: f32, selected: bool, hovered: bool) {
    let c = currentColorScheme();
    let color = if selected {
        c.primaryContainer
    } else if hovered {
        c.surfaceVariant
    } else {
        c.surface
    };
    surface(x, y, w, h, color, 0.0);
}

/// Win11 细滚动条：几何与配色复用 rustmp 控件层的 `thinScrollbarVisual`。
/// `bar_right` 为轨道右缘 x，悬停/拖动时向左加粗到 8px 并加深滑块。
pub fn thin_scrollbar(
    bar_right: f32,
    track_y: f32,
    track_h: f32,
    thumb_h: f32,
    range: usize,
    scroll: usize,
    active: bool,
) {
    let c = currentColorScheme();
    let v = rustmp::material3::scrollbar::thinScrollbarVisual(
        bar_right, track_y, track_h, thumb_h, range, scroll, active, &c,
    );
    rect(v.x, v.trackY, v.width, v.trackH, v.trackColor);
    rrect(v.x, v.thumbY, v.width, v.thumbH, v.width / 2.0, v.thumbColor);
}
