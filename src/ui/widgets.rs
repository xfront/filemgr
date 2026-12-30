//! UI 基础绘制件：全部在 `Canvas` 的局部坐标系内绘制，不出现任何
//! `Modifier.offset` / `withLayoutOffset` 绝对坐标平移。
//!
//! 容器定位交给父级 `Column`/`Row`/`LayoutBox` + `Modifier`；本模块的绘制与命中
//! 经 `currentComposer()` 落地，自动叠加父级布局偏移，坐标一律相对所在 `Canvas` 原点。

use rustmp::material3::prelude::currentColorScheme;
use rustmp::runtime::prelude::currentComposer;
use rustmp::runtime::runtime::{Color, DrawCmd, PointerInputEvent, PointerPhase};

/// 局部坐标绘制文本（对齐 `DrawScope.drawText`，经 `DrawCmd::Text` 降级）。
pub fn text(s: &str, x: f32, y: f32, size: f32, color: Color) {
    currentComposer().draw(DrawCmd::Text {
        x, y, text: s.to_string(), size, color,
    });
}

pub fn text_in(s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, color: Color) {
    let tw = s.chars().count() as f32 * size * 0.56;
    text(s, x + ((w - tw).max(0.0)) / 2.0, y + (h - size) / 2.0, size, color);
}

pub fn surface(x: f32, y: f32, w: f32, h: f32, color: Color, radius: f32) {
    if w > 0.0 && h > 0.0 {
        if radius > 0.0 {
            currentComposer().draw(DrawCmd::RRect { x, y, width: w, height: h, radius, color });
        } else {
            currentComposer().draw(DrawCmd::Rect { x, y, width: w, height: h, color });
        }
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32, color: Color) {
    surface(x, y, w, h, color, 0.0);
}

pub fn rrect(x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    surface(x, y, w, h, color, radius);
}

pub fn divider(x: f32, y: f32, w: f32) {
    rect(x, y, w, 1.0, currentColorScheme().outline);
}

/// 局部坐标自登记点击命中区（框架 `registerHit` 自动叠加父级布局偏移）。
pub fn click(x: f32, y: f32, w: f32, h: f32, action: impl Fn() + 'static) {
    if w > 0.0 && h > 0.0 {
        currentComposer().registerHit(x, y, w, h, action);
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
        let fired = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = fired.clone();
        let enter = std::rc::Rc::new(on_enter);
        currentComposer().registerHover(x, y, w, h, move |event: &PointerInputEvent| {
            match event.phase {
                PointerPhase::Down | PointerPhase::Move => {
                    if !flag.get() {
                        flag.set(true);
                        enter();
                    }
                }
                PointerPhase::Up | PointerPhase::Cancel => flag.set(false),
            }
            true
        });
        currentComposer().registerHit(x, y, w, h, action);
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
    let c = currentColorScheme();
    let (container, content) = if !enabled {
        (c.surfaceVariant, c.outline)
    } else if primary {
        (c.primary, c.onPrimary)
    } else {
        (c.surfaceVariant, c.onSurface)
    };
    rrect(x, y, w, h, 6.0, container);
    text_in(label, x, y, w, h, 12.0, content);
    if enabled {
        click(x, y, w, h, action);
    }
}

/// 命令栏按钮：对齐 Win11，图标在左、文字在右横向单行；`label` 为空时只画居中图标
/// （用于右侧纯图标次要按钮）。禁用态文字灰化且不响应点击。
/// 悬停与点击都经框架 `registerHover`/`registerHit` 自登记，`hover_mask` 位记录悬停态。
pub fn command_button(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    glyph: &str,
    label: &str,
    enabled: bool,
    index: usize,
    hover_mask: rustmp::runtime::runtime::MutableState<u32>,
    action: impl Fn() + 'static,
) {
    let c = currentColorScheme();
    let bit = 1u32 << index;
    let hovered = enabled && (hover_mask.get() & bit) != 0;
    let (container, content, label_color) = if !enabled {
        (c.surface, c.outline, [c.onSurfaceVariant[0], c.onSurfaceVariant[1], c.onSurfaceVariant[2], 0.45])
    } else if hovered {
        (c.primaryContainer, c.onPrimaryContainer, c.onPrimaryContainer)
    } else {
        (c.surfaceVariant, c.onSurface, c.onSurface)
    };
    rrect(x, y, w, h, 6.0, container);
    let gsize = 16.0;
    let gw = crate::ui::list::text_width(glyph, gsize);
    let gy = y + (h - gsize) / 2.0;
    if label.is_empty() {
        text(glyph, x + (w - gw) / 2.0, gy, gsize, content);
    } else {
        let lsize = 11.0;
        let lw = crate::ui::list::text_width(label, lsize);
        let left = x + ((w - gw - 4.0 - lw).max(0.0)) / 2.0;
        text(glyph, left, gy, gsize, content);
        text(label, left + gw + 4.0, y + (h - lsize) / 2.0, lsize, label_color);
    }
    let mask = hover_mask;
    let enter = move || { let v = mask.get(); mask.set(v | bit); crate::state::bump(); };
    let exit = move || { let v = mask.get(); mask.set(v & !bit); crate::state::bump(); };
    let hovered_flag = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = hovered_flag.clone();
    currentComposer().registerHover(x, y, w, h, move |event: &PointerInputEvent| {
        match event.phase {
            PointerPhase::Down | PointerPhase::Move => {
                if !flag.get() { flag.set(true); enter(); }
            }
            PointerPhase::Up | PointerPhase::Cancel => {
                if flag.get() { flag.set(false); exit(); }
            }
        }
        true
    });
    if enabled {
        currentComposer().registerHit(x, y, w, h, action);
    }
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
    rect(x, y, w, h, color);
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
