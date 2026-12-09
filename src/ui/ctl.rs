//! 外壳用的 Win11 控件原语：悬停按钮、图标按钮、分隔线、搜索框等。
//!
//! 库里的 M3 按钮带波纹与固定高度，视觉偏 Material；资源管理器需要的是
//! 「方角 4px、悬停淡灰、图标 + 文本」的扁平按钮，故在这里自己搭。

use compose::layout::{
    Alignment, Arrangement, CrossAxisAlignment, DrawBuilder, Modifier, NodeRef, Policy, Row,
    TextStyle, add_node, dispatch_click_at, with_content_scope,
};
use compose::material::{IconName, icon, theme_colors};
use compose::prelude::Color;
use compose::runtime::{mutable_state_of, remember};
use compose::material::widgets::{InputSelectAll, Text};

use super::theme;

/// 把键盘焦点交给 `box_id` 里唯一的文本框，并全选内容。
///
/// 引擎只在点击时聚焦文本框：F2 / Ctrl+L 这类键盘入口没有点击，不补这一下的话
/// 按键会落到列表导航上，输入法也写不进框里。只在编辑框出现的首帧调用。
pub fn grab_field(box_id: NodeRef) {
    // 文本框可能排在缩略图后面（为了绘制层级），按 text_value 找它而不是取第一个孩子。
    let field = box_id
        .borrow()
        .children
        .iter()
        .rev()
        .find(|id| id.borrow().text_value.is_some())
        .cloned();
    let Some(field) = field else { return };
    dispatch_click_at(field, 0.0, 0.0);
    InputSelectAll();
}

/// 悬停高亮 + 点击的容器，返回节点 id（可当作菜单锚点）。
pub fn pressable(
    modifier: Modifier,
    radius: f32,
    enabled: bool,
    on_click: impl FnMut() + 'static,
    content: impl Fn() + 'static,
) -> NodeRef {
    let hovered = remember(|| mutable_state_of(false));
    let dark = theme_colors().is_dark();
    let is_h = hovered.get();
    let bg = if enabled && is_h {
        theme::hover(dark)
    } else {
        Color::TRANSPARENT
    };
    let id = add_node(
        Policy::Box(Alignment::Center),
        modifier.background(bg, radius),
    );
    {
        let mut n = id.borrow_mut();
        n.on_click = if enabled {
            Some(Box::new(on_click))
        } else {
            None
        };
        n.hover_handler = Some(Box::new(move |e| hovered.set(e)));
    }
    with_content_scope(id.clone(), content);
    id
}

/// 工具条按钮：`图标 + 文本`。
pub fn tool_button(
    label: &str,
    ic: Option<IconName>,
    enabled: bool,
    on_click: impl FnMut() + 'static,
) -> NodeRef {
    let colors = theme_colors();
    let fg = if enabled {
        colors.on_surface
    } else {
        colors.on_surface_variant.with_alpha(0.45)
    };
    let l = label.to_string();
    pressable(
        Modifier::new().height(32.0).padding_hv(9.0, 0.0),
        4.0,
        enabled,
        on_click,
        move || {
            let l = l.clone();
            Row(
                Modifier::new(),
                Arrangement::Start,
                CrossAxisAlignment::Center,
                move || {
                    if let Some(name) = ic {
                        icon(name, 15.0, fg, Modifier::new());
                        Text(
                            l.clone(),
                            theme::body(fg),
                            Modifier::new().padding_ltrb(6.0, 0.0, 0.0, 0.0),
                        );
                    } else {
                        Text(l.clone(), theme::body(fg), Modifier::new());
                    }
                },
            );
        },
    )
}

/// 纯图标按钮（返回 / 前进 / 向上 / 新建标签）。
pub fn icon_button(
    ic: IconName,
    size: f32,
    enabled: bool,
    on_click: impl FnMut() + 'static,
) -> NodeRef {
    let colors = theme_colors();
    let fg = if enabled {
        colors.on_surface
    } else {
        colors.on_surface_variant.with_alpha(0.4)
    };
    pressable(
        Modifier::new().size(size, size),
        4.0,
        enabled,
        on_click,
        move || icon(ic, size * 0.58, fg, Modifier::new()),
    )
}

/// 带下拉箭头的图标按钮（排序 / 查看）。
pub fn menu_button(label: &str, ic: IconName, on_click: impl FnMut() + 'static) -> NodeRef {
    let colors = theme_colors();
    let fg = colors.on_surface;
    let l = label.to_string();
    pressable(
        Modifier::new().height(32.0).padding_hv(9.0, 0.0),
        4.0,
        true,
        on_click,
        move || {
            let l = l.clone();
            Row(
                Modifier::new(),
                Arrangement::Start,
                CrossAxisAlignment::Center,
                move || {
                    icon(ic, 15.0, fg, Modifier::new());
                    Text(
                        l.clone(),
                        theme::body(fg),
                        Modifier::new().padding_ltrb(6.0, 0.0, 4.0, 0.0),
                    );
                    icon(
                        IconName::ChevronDown,
                        10.0,
                        colors.on_surface_variant,
                        Modifier::new(),
                    );
                },
            );
        },
    )
}

/// 定宽单行文本：超宽处折成省略号（引擎的 Text 只会换行，列表/标签页需要截断）。
/// `align`：0 左、1 中、2 右。
pub fn clip_text(text: &str, style: TextStyle, w: f32, align: u8, modifier: Modifier) -> NodeRef {
    let t = text.to_string();
    let id = add_node(Policy::Leaf, modifier.width(w));
    id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, _dw, h| {
        let shown = theme::ellipsize(&t, &style, w);
        let tw = theme::text_width(&shown, &style);
        let lh = theme::line_height(&style);
        let th = style.size.value();
        let ty = y + (h - lh) * 0.5;
        let tx = match align {
            1 => x + (w - tw).max(0.0) * 0.5,
            2 => x + (w - tw).max(0.0),
            _ => x,
        };
        b.draw_text(tx, ty, &shown, &style, w.max(th));
    }));
    id
}

/// 自适应单行文本：宽度由布局分配，绘制时按实际宽度折成省略号。
/// 用于可拖动分割面板内部，文字随面板宽度变化。
pub fn clip_text_flex(text: &str, style: TextStyle, align: u8, modifier: Modifier) -> NodeRef {
    let t = text.to_string();
    let id = add_node(Policy::Leaf, modifier);
    id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, dw, h| {
        let w = dw.max(1.0);
        let shown = theme::ellipsize(&t, &style, w);
        let tw = theme::text_width(&shown, &style);
        let lh = theme::line_height(&style);
        let th = style.size.value();
        let ty = y + (h - lh) * 0.5;
        let tx = match align {
            1 => x + (w - tw).max(0.0) * 0.5,
            2 => x + (w - tw).max(0.0),
            _ => x,
        };
        b.draw_text(tx, ty, &shown, &style, w.max(th));
    }));
    id
}

/// 1px 竖线（工具条分组）。
pub fn vdiv(height: f32) {
    let colors = theme_colors();
    let m = Modifier::new()
        .width(1.0)
        .height(height)
        .background(colors.outline_variant, 0.0);
    add_node(Policy::Leaf, m);
}

/// 一条水平细线。
pub fn hdiv() {
    let colors = theme_colors();
    add_node(
        Policy::Leaf,
        Modifier::new()
            .fill_max_width()
            .height(1.0)
            .background(colors.outline_variant, 0.0),
    );
}
