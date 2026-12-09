//! Win11 外壳：标签栏、工具栏、地址栏、侧栏、内容区与状态栏。
//!
//! 五段条带 + 一个可伸缩的主体，都是固定高度的 Row；主体用 weight 吃掉剩余空间，
//! 因此窗口缩放时只有列表与侧栏变化，条带不会跟着抖。

use std::path::PathBuf;

use compose::layout::{
    Alignment, Arrangement, Box, Canvas, Column, CrossAxisAlignment, DrawBuilder, Modifier, NodeRef,
    Policy, Row, Spacer, add_node, dispatch_click_at, last_click_local, viewport_size,
    with_content_scope,
};
use compose::material::{IconName, glass_spec, icon, liquid_glass_enabled, theme_colors};
use compose::prelude::Color;
use compose::render::{current_window, on_maximized_changed, start_window_drag};
use compose::runtime::{mutable_state_of, remember};
use compose::material::widgets::{
    BareTextField, GlassOrBg, InputSelectAll, SplitRow, TabCallbacks, TabItem, TabMoreMode,
    TabPage, TabPageHost, TabStrip, TabStripOptions, set_on_submit,
};
use std::rc::Rc;

use super::{ctl, dialogs, icons, list, menu, preview, theme};
use crate::fs::entry::{self, Glyph};
use crate::fs::places::{self, KnownFolder};
use crate::i18n::t;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, MainLazy};

/// 本轮重组里所有标签页的节点（与 `TabStrip` 共用同一 Rc），供拖拽排序做命中测试。
static TAB_NODES: MainLazy<std::cell::RefCell<Option<Rc<std::cell::RefCell<Vec<NodeRef>>>>>> =
    MainLazy::new(|| std::cell::RefCell::new(None));
/// 拖拽中的标签页：`(当前下标, 起点 x, 上次换位时刻)`。
static TAB_DRAG: MainLazy<std::cell::Cell<Option<(usize, f32, std::time::Instant)>>> =
    MainLazy::new(|| std::cell::Cell::new(None));
/// 标题行里的可点击节点（导航键 / 新建 / 折叠菜单 / 窗口按钮）：按在它们身上不能顺手把窗口拖走。
static STRIP_HOT: MainLazy<std::cell::RefCell<Option<Rc<std::cell::RefCell<Vec<NodeRef>>>>>> =
    MainLazy::new(|| std::cell::RefCell::new(None));
/// 地址输入框的外框节点：点击落在它之外视为地址栏失焦。
static ADDRESS_BOX: MainLazy<std::cell::RefCell<Option<NodeRef>>> =
    MainLazy::new(|| std::cell::RefCell::new(None));
/// 标题行空白处按下的起点 `(x, y)`：连着移动就是拖窗口。
static BG_PRESS: MainLazy<std::cell::Cell<Option<(f32, f32)>>> =
    MainLazy::new(|| std::cell::Cell::new(None));
/// 上一次在标题行空白处松手的时刻：两次间隔够短就是「双击切最大化」。
static BG_TAP: MainLazy<std::cell::Cell<Option<std::time::Instant>>> =
    MainLazy::new(|| std::cell::Cell::new(None));
/// 本轮重组里侧栏树的可放置目录节点，供文件拖放做命中测试。
static TREE_NODES: MainLazy<std::cell::RefCell<Vec<(NodeRef, PathBuf)>>> =
    MainLazy::new(|| std::cell::RefCell::new(Vec::new()));

/// 标题行的原始鼠标入口，由 `input` 层在框选之前转发。
///
/// 引擎的点击模型不区分「按下后拖动」，所以只能在 raw 层做：按下记住起点，
/// 横向移动超过阈值才进入拖拽，每越过相邻标签页就换一次位。阈值取 10px，
/// 大于引擎的 `TAP_SLOP`（8px），拖完不会再补一次「选中」点击。
///
/// 无边框之后这里还兼管窗口本身：按在标签页和按钮之外的空白处，拖一下移动窗口、
/// 双击切换最大化。
pub fn tab_mouse(ev: &compose::raw_input::RawEvent, win_w: f32) -> bool {
    use compose::raw_input::RawEvent;
    use std::time::Instant;
    let (vw, _) = viewport_size();
    let scale = if vw > 0.0 { win_w / vw } else { 1.0 };
    match ev {
        RawEvent::Press { x, y, button } => {
            // 起点落在哪个标签页上（右端 26px 是关闭按钮，不参与拖拽）。
            TAB_DRAG.set(None);
            BG_PRESS.set(None);
            if *button != 0 {
                return false;
            }
            let (lx, ly) = (*x / scale, *y / scale);
            if ly > theme::TAB_STRIP_H {
                return false;
            }
            let nodes = tab_nodes();
            for (i, id) in nodes.borrow().iter().cloned().enumerate() {
                let (ax, ay, aw, _ah) = compose::layout::node_abs_rect(id);
                if lx >= ax && lx <= ax + aw - 26.0 && ly >= ay {
                    TAB_DRAG.set(Some((i, lx, Instant::now())));
                    return false;
                }
            }
            if on_hot(lx, ly) {
                return false;
            }
            if BG_TAP.with(|t| t.get().is_some_and(|s| s.elapsed().as_millis() < 400)) {
                BG_TAP.set(None);
                dispatch(Intent::ToggleMaximize);
                return false;
            }
            // Wayland 只认「按下那一刻」发起的移动请求（winit 的 drag_window 在 Wayland 上
            // 必须来自按键事件），等超过阈值再喊已经来不及，所以那边一按就交给合成器。
            if drag_on_press() {
                if let Some(win) = current_window() {
                    start_window_drag(win);
                }
                return false;
            }
            BG_PRESS.set(Some((lx, ly)));
            false
        }
        RawEvent::Move { x, y } => {
            let (lx, ly) = (*x / scale, *y / scale);
            // 空白处拖拽：超过几个像素才交给 OS 移动窗口，否则普通点击会被当成拖动。
            if BG_PRESS.with(|p| {
                p.get()
                    .is_some_and(|(sx, sy)| (lx - sx).abs() + (ly - sy).abs() > 6.0)
            }) {
                BG_PRESS.set(None);
                if let Some(win) = current_window() {
                    start_window_drag(win);
                }
                return false;
            }
            let Some((idx, start, last_swap)) = TAB_DRAG.get() else {
                return false;
            };
            if ly > theme::TAB_STRIP_H || (lx - start).abs() < 10.0 {
                return false;
            }
            // 一次移动最多换一格，且要隔开一点，否则换位后的旧矩形会立刻把位置换回去。
            if last_swap.elapsed().as_millis() < 120 {
                return true;
            }
            let Some(id) = tab_nodes().borrow().get(idx).cloned() else {
                TAB_DRAG.set(None);
                return false;
            };
            let (ax, _ay, aw, _ah) = compose::layout::node_abs_rect(id);
            // 只和紧邻的标签页交换：跨多页的判定在旧矩形下容易抖。
            let n = state::tab_count();
            if lx < ax && idx > 0 {
                dispatch(Intent::MoveTab {
                    from: idx,
                    to: idx - 1,
                });
                TAB_DRAG.set(Some((idx - 1, start, Instant::now())));
            } else if lx > ax + aw && idx + 1 < n {
                dispatch(Intent::MoveTab {
                    from: idx,
                    to: idx + 1,
                });
                TAB_DRAG.set(Some((idx + 1, start, Instant::now())));
            }
            true
        }
        RawEvent::Release { .. } => {
            // 松手一定要放行：引擎靠它收尾按压状态，吞掉会让后续点击失灵。
            if BG_PRESS.take().is_some() {
                BG_TAP.set(Some(Instant::now()));
            }
            TAB_DRAG.set(None);
            false
        }
        _ => false,
    }
}

/// 标题行空白处的拖拽是否要「按下即交给系统」：Wayland 的 move 请求只能在按键事件里发起。
fn drag_on_press() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WAYLAND_DISPLAY").is_some())
}

/// 落点是否命中标题行里的按钮：按钮自己处理点击，不能同时把窗口拖走。
fn on_hot(x: f32, y: f32) -> bool {
    let nodes = hot_nodes();
    nodes.borrow().iter().any(|id| {
        let (ax, ay, aw, ah) = compose::layout::node_abs_rect(id.clone());
        x >= ax && x <= ax + aw && y >= ay && y <= ay + ah
    })
}

/// 把节点登记成「标题行里的可点击区」：按在这些节点上不应该顺带拖动窗口。
fn hot(ids: &[NodeRef]) {
    hot_nodes().borrow_mut().extend_from_slice(ids);
}

/// 外壳根节点：五段条带 + 主体，浮层（菜单/对话框/Quick Look）挂在同一作用域。
pub fn shell() {
    let colors = theme_colors();
    // 无边框窗口的收尾：圆角交给 DWM，最大化状态要回流给自绘的「最大化/还原」按钮。
    remember(|| {
        dispatch(Intent::ShellReady);
        if let Some(win) = current_window() {
            on_maximized_changed(win, |m| dispatch(Intent::WindowMaximized(m)));
        }
    });
    let id = add_node(
        Policy::Column {
            arrangement: Arrangement::Start,
            cross: CrossAxisAlignment::Stretch,
        },
        GlassOrBg(
            Modifier::new().fill_max_size(),
            glass_spec(),
            colors.surface,
            0.0,
        ),
    );
    state::note_shell_root(id.clone());
    with_content_scope(id, move || {
        tab_strip();
        let pages = (0..state::tab_count())
            .filter_map(state::tab_id)
            .map(|id| TabPage::new(id, move || state::with_tab_ctx(id, || tab_panel())))
            .collect::<Vec<_>>();
        TabPageHost(
            &pages,
            state::active_tab_id(),
            Modifier::new().fill_max_width().weight(1.0, true),
        );
        menu::menu_layer();
        dialogs::dialog_layer();
        preview::quick_look_layer();
    });
}

// ══════════════════════════════ 标签栏 ══════════════════════════════

/// 一个标签页里的整套内容（对应截图红框区域）。
fn tab_panel() {
    // 订阅全局 revision：模型一变，这个常驻面板重算自己的标签页快照。
    let _ = state::revision_state().get();
    toolbar();
    address_bar();
    body();
    status_bar();
}

fn tab_strip() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let count = state::tab_count();
    let active = state::active_index();
    hot_nodes().borrow_mut().clear();
    let items = (0..count)
        .map(|i| {
            let glyph = state::tab_glyph(i);
            TabItem::new(state::tab_title(i))
                .leading(move || icons::entry_icon(glyph, 16.0, Modifier::new()))
                .closable(true)
        })
        .collect::<Vec<_>>();
    let callbacks = TabCallbacks {
        on_select: Some(Rc::new(|i| dispatch(Intent::ActivateTab(i)))),
        on_close: Some(Rc::new(|i| dispatch(Intent::CloseTab(i)))),
        on_middle_click: Some(Rc::new(|i| dispatch(Intent::CloseTab(i)))),
        on_secondary_click: Some(Rc::new(move |i| {
            let tab_path = state::tab_path(i).unwrap_or_default();
            menu::open_at_cursor(vec![
                vec![
                    menu::MItem::new(&t("复制路径"), menu::Act::CopyPath)
                        .at(Some(tab_path.clone())),
                    menu::MItem::new(&t("在文件资源管理器中打开"), menu::Act::OpenExplorer)
                        .at(Some(tab_path.clone())),
                ],
                vec![
                    menu::MItem::new(&t("关闭标签页"), menu::Act::CloseTab(i))
                        .if_enabled(count > 1),
                    menu::MItem::new(&t("关闭其他标签页"), menu::Act::CloseOthers(i))
                        .if_enabled(count > 1),
                ],
            ]);
        })),
        on_new: Some(Rc::new(|| dispatch(Intent::NewTab(None)))),
    };
    let options = TabStripOptions {
        callbacks,
        tab_ids: Some(tab_nodes()),
        hot_nodes: Some(hot_nodes()),
        // 返回 / 前进 / 向上已移到地址栏左侧；标题栏左侧留白可供拖动窗口。
        leading: None,
        trailing: Some(Rc::new(|| caption_buttons())),
        more: TabMoreMode::Always,
        more_icon: IconName::ChevronDown,
        show_new: true,
        tab_width: Some(theme::TAB_W),
        height: Some(theme::TAB_STRIP_H),
    };
    TabStrip(
        &items,
        active,
        GlassOrBg(
            Modifier::new()
                .fill_max_width()
                .height(theme::TAB_STRIP_H)
                .padding_ltrb(8.0, 0.0, 0.0, 0.0),
            glass_spec(),
            theme::strip(dark),
            0.0,
        ),
        options,
    );
}

/// 组件与 raw 层共享的标签节点表。
fn tab_nodes() -> Rc<std::cell::RefCell<Vec<NodeRef>>> {
    TAB_NODES.with(|c| {
        let mut c = c.borrow_mut();
        c.get_or_insert_with(|| Rc::new(std::cell::RefCell::new(Vec::new())))
            .clone()
    })
}

/// 组件与外壳共享的「不可拖窗口」节点表。
fn hot_nodes() -> Rc<std::cell::RefCell<Vec<NodeRef>>> {
    STRIP_HOT.with(|c| {
        let mut c = c.borrow_mut();
        c.get_or_insert_with(|| Rc::new(std::cell::RefCell::new(Vec::new())))
            .clone()
    })
}

/// 自绘窗口按钮：最小化 / 最大化(还原) / 关闭，各 46×40，关闭键贴右上角。
fn caption_buttons() {
    // macOS 用系统标题栏（见 main.rs 的 window_config），红绿灯归系统画。
    if cfg!(target_os = "macos") {
        return;
    }
    let restore = state::window_maximized();
    let min = caption_button(Cap::Min, restore);
    let max = caption_button(Cap::Max, restore);
    let close = caption_button(Cap::Close, restore);
    hot(&[min, max, close]);
}

#[derive(Clone, Copy)]
enum Cap {
    Min,
    Max,
    Close,
}

fn caption_button(kind: Cap, restore: bool) -> NodeRef {
    let colors = theme_colors();
    let hovered = remember(|| mutable_state_of(false));
    let close = matches!(kind, Cap::Close);
    let is_h = hovered.get();
    // 关闭键的悬停是 Win11 标志性的红底白叉，另外两个只有一层浅灰。
    let bg = if is_h && close {
        Color::hex(0xC42B1C)
    } else if is_h {
        theme::hover(colors.is_dark())
    } else {
        Color::TRANSPARENT
    };
    let fg = if is_h && close {
        Color::WHITE
    } else {
        colors.on_surface
    };
    let id = add_node(
        Policy::Box(Alignment::Center),
        Modifier::new()
            .size(theme::CAPTION_W, theme::TAB_STRIP_H)
            .background(bg, 0.0),
    );
    {
        let h = id.clone();
        let mut n = h.borrow_mut();
        n.hover_handler = Some(Box::new(move |e| hovered.set(e)));
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            caption_glyph(b, x, y, w, h, fg, kind, restore);
        }));
        n.on_click = Some(Box::new(move || match kind {
            Cap::Min => dispatch(Intent::MinimizeWindow),
            Cap::Max => dispatch(Intent::ToggleMaximize),
            Cap::Close => dispatch(Intent::CloseWindow),
        }));
    }
    id
}

/// 窗口按钮的字形：引擎没有这三个图标，只能按 Win11 的 10×10 线框自己画。
fn caption_glyph(
    b: &mut DrawBuilder,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    c: Color,
    kind: Cap,
    restore: bool,
) {
    let (cx, cy) = (x + w * 0.5, y + h * 0.5);
    match kind {
        Cap::Min => b.line(cx - 5.0, cy, cx + 5.0, cy, c, 1.0),
        Cap::Close => {
            b.line(cx - 5.0, cy - 5.0, cx + 5.0, cy + 5.0, c, 1.0);
            b.line(cx + 5.0, cy - 5.0, cx - 5.0, cy + 5.0, c, 1.0);
        }
        Cap::Max => {
            if restore {
                // 还原：两个错开的方框，后面那个只露出右上两笔。
                b.line(cx - 3.0, cy - 6.0, cx + 6.0, cy - 6.0, c, 1.0);
                b.line(cx + 6.0, cy - 6.0, cx + 6.0, cy + 3.0, c, 1.0);
                outline(b, cx - 6.0, cy - 3.0, 9.0, 9.0, c);
            } else {
                outline(b, cx - 5.0, cy - 5.0, 10.0, 10.0, c);
            }
        }
    }
}

/// 1px 矩形线框（DrawBuilder 没有描边矩形图元）。
fn outline(b: &mut DrawBuilder, x: f32, y: f32, w: f32, h: f32, c: Color) {
    b.line(x, y, x + w, y, c, 1.0);
    b.line(x + w, y, x + w, y + h, c, 1.0);
    b.line(x + w, y + h, x, y + h, c, 1.0);
    b.line(x, y + h, x, y, c, 1.0);
}

// ══════════════════════════════ 工具栏 ══════════════════════════════

/// 工具栏主题下拉：配色、明暗、液态玻璃。
fn theme_menu() -> Vec<Vec<menu::MItem>> {
    use menu::{Act, MItem};
    let cur = state::theme_id();
    let dark = state::is_dark();
    let glass = liquid_glass_enabled();
    let themes = theme::THEMES
        .iter()
        .enumerate()
        .map(|(i, t)| MItem::new(t.name, Act::Theme(i)).check(i == cur))
        .collect();
    vec![
        themes,
        vec![
            MItem::new(&t("浅色"), Act::ToggleDark)
                .check(!dark)
                .if_enabled(dark),
            MItem::new(&t("深色"), Act::ToggleDark)
                .check(dark)
                .if_enabled(!dark),
        ],
        vec![MItem::new(&t("液态玻璃"), Act::LiquidGlass(!glass)).check(glass)],
        vec![
            MItem::new(&t("简体中文"), Act::Language("zh_CN".into()))
                .check(crate::i18n::current_lang() == "zh_CN"),
            MItem::new(&t("English"), Act::Language("en_US".into()))
                .check(crate::i18n::current_lang() == "en_US"),
        ],
    ]
}

fn toolbar() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let virtual_dir = places::is_virtual(&state::current_path());
    let has_sel = state::selected_count() > 0;
    let has_clip = state::has_clipboard();
    // 窄窗口按 Win11 的做法把文字收成图标，再窄就干脆不放（重命名有 F2、共享本来就是占位，
    // 两者在 ⋮ 菜单和右键菜单里都还在）。
    let (vw, _) = viewport_size();
    let labeled = vw >= 900.0;
    let extras = vw >= 1060.0;
    let lab = move |s: &'static str| if labeled { t(s) } else { String::new() };
    Row(
        GlassOrBg(
            Modifier::new()
                .fill_max_width()
                .height(theme::TOOLBAR_H)
                .padding_ltrb(8.0, 0.0, 8.0, 0.0),
            glass_spec(),
            theme::strip(dark),
            0.0,
        ),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            anchored_button(&t("新建"), IconName::Add, !virtual_dir, list::new_menu);
            ctl::vdiv(20.0);
            ctl::tool_button(&lab("剪切"), Some(IconName::Edit), has_sel, || {
                dispatch(Intent::CopySelection { cut: true })
            });
            ctl::tool_button(&lab("复制"), Some(IconName::Copy), has_sel, || {
                dispatch(Intent::CopySelection { cut: false })
            });
            ctl::tool_button(
                &lab("粘贴"),
                Some(IconName::Save),
                !virtual_dir && has_clip,
                || dispatch(Intent::Paste),
            );
            if extras {
                ctl::tool_button(&t("重命名"), None, state::selected_count() == 1, || {
                    dispatch(Intent::RenameFocused)
                });
                ctl::tool_button(&t("共享"), Some(IconName::Share), false, || {});
            }
            ctl::tool_button(&lab("删除"), Some(IconName::Delete), has_sel, || {
                dispatch(Intent::Delete { permanent: false })
            });
            Spacer(Modifier::new().weight(1.0, false));
            anchored_button(&lab("排序"), IconName::List, true, list::sort_menu);
            anchored_button(&lab("查看"), IconName::Grid, true, list::view_menu);
            anchored_button(&lab("筛选器"), IconName::Filter, true, list::filter_menu);
            ctl::tool_button(&lab("预览窗格"), Some(IconName::Info), true, || {
                dispatch(Intent::TogglePreview)
            });
            ctl::vdiv(20.0);
            let theme_btn = ctl::icon_button(IconName::Palette, 30.0, true, move || {});
            let anchor = theme_btn;
            {
                let h = anchor.clone();
                h.borrow_mut().on_click = Some(Box::new(move || {
                    menu::open_below(anchor.clone(), theme_menu());
                }));
            }
            let overflow = ctl::icon_button(IconName::MoreVert, 30.0, true, move || {});
            let anchor = overflow;
            {
                let h = anchor.clone();
                h.borrow_mut().on_click = Some(Box::new(move || {
                    menu::open_below(anchor.clone(), list::blank_menu());
                }));
            }
        },
    );
}

/// 工具栏下拉按钮：先建节点，再把「在自己下方开菜单」挂到它的 on_click 上。
fn anchored_button(
    label: &str,
    ic: IconName,
    enabled: bool,
    build: fn() -> Vec<Vec<menu::MItem>>,
) -> NodeRef {
    let id = if enabled {
        ctl::menu_button(label, ic, move || {})
    } else {
        ctl::tool_button(label, None, false, move || {})
    };
    let anchor = id.clone();
    {
        let h = anchor.clone();
        h.borrow_mut().on_click = Some(Box::new(move || menu::open_below(anchor.clone(), build())));
    }
    id
}

// ══════════════════════════════ 地址栏 ══════════════════════════════

/// 返回 / 前进 / 向上：从标题栏移到这里，前进后退保留右键历史菜单。
fn nav_buttons() {
    Row(
        Modifier::new(),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        || {
            let back = ctl::icon_button(IconName::ChevronLeft, 30.0, state::can_back(), || {
                dispatch(Intent::Back)
            });
            let fwd = ctl::icon_button(IconName::ChevronRight, 30.0, state::can_forward(), || {
                dispatch(Intent::Forward)
            });
            ctl::icon_button(IconName::ChevronUp, 30.0, state::can_up(), || {
                dispatch(Intent::Up)
            });
            {
                let node = back.clone();
                back.borrow_mut().on_secondary_click = Some(Box::new(move || {
                    let sections = history_menu(state::back_paths());
                    if !sections.is_empty() {
                        menu::open_below(node.clone(), sections);
                    }
                }));
            }
            {
                let node = fwd.clone();
                fwd.borrow_mut().on_secondary_click = Some(Box::new(move || {
                    let sections = history_menu(state::forward_paths());
                    if !sections.is_empty() {
                        menu::open_below(node.clone(), sections);
                    }
                }));
            }
        },
    );
}

/// 地址栏左侧的快捷跳转按钮：只显示图标，字形沿用侧栏树节点。
fn jump_button(glyph: Glyph, on_click: impl FnMut() + 'static) -> NodeRef {
    ctl::pressable(
        Modifier::new().size(30.0, 30.0),
        4.0,
        true,
        on_click,
        move || icons::entry_icon(glyph, 18.0, Modifier::new()),
    )
}

fn address_bar() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let editing = state::address_edit();
    Row(
        GlassOrBg(
            Modifier::new()
                .fill_max_width()
                .height(theme::ADDR_H)
                .padding_ltrb(8.0, 4.0, 8.0, 4.0),
            glass_spec(),
            theme::strip(dark),
            0.0,
        ),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            nav_buttons();
            ctl::vdiv(16.0);
            jump_button(Glyph::Home, || {
                dispatch(Intent::Navigate(places::home_path()));
            });
            jump_button(Glyph::Computer, || {
                dispatch(Intent::Navigate(PathBuf::from(places::THIS_PC)));
            });
            Spacer(Modifier::new().width(6.0));
            let box_id = add_node(
                Policy::Box(Alignment::CenterStart),
                GlassOrBg(
                    Modifier::new()
                        .weight(1.0, true)
                        .height(30.0)
                        .padding_ltrb(6.0, 0.0, 6.0, 0.0),
                    glass_spec(),
                    colors.surface_container,
                    theme::R_FIELD,
                ),
            );
            ADDRESS_BOX.with(|a| *a.borrow_mut() = Some(box_id.clone()));
            {
                let mut n = box_id.borrow_mut();
                if !editing {
                    n.on_click = Some(Box::new(|| dispatch(Intent::BeginAddress)));
                }
            }
            with_content_scope(box_id.clone(), move || {
                if editing {
                    address_field();
                    if state::take_field_focus(state::Field::Address) {
                        ctl::grab_field(box_id.clone());
                    }
                } else {
                    breadcrumbs();
                }
            });
            Spacer(Modifier::new().width(6.0));
            search_box();
        },
    );
}

/// 逻辑坐标是否落在地址输入框内（点击外部 = 地址栏失焦）。
pub fn address_hit(x: f32, y: f32) -> bool {
    ADDRESS_BOX.with(|a| {
        let Some(id) = a.borrow().clone() else {
            return false;
        };
        let (ax, ay, aw, ah) = compose::layout::node_abs_rect(id);
        x >= ax && x <= ax + aw && y >= ay && y <= ay + ah
    })
}

/// 面包屑：宽度不够时把最前面的层级折进「…」（和 Win11 一样，深层路径不会顶掉搜索框）。
fn breadcrumbs() {
    let colors = theme_colors();
    let crumbs = places::breadcrumbs(&state::current_path());
    let n = crumbs.len();
    if n == 0 {
        return;
    }
    let body = theme::body(colors.on_surface);
    let w_of = |l: &str| (theme::text_width(l, &body) + 10.0).min(320.0);
    let (vw, _) = viewport_size();
    // 地址行左右内边距 8+8、导航按钮 30*3 + 竖线 16、主页/计算机 30*2 + 间隔 6、
    // 搜索框 220 + 间隔 6、地址框自身内边距 6+6。
    let avail = (vw - 436.0).max(220.0);
    const SEP: f32 = 13.0;
    let total: f32 = crumbs.iter().map(|(l, _)| w_of(l)).sum::<f32>() + (n - 1) as f32 * SEP;
    let mut first = 0usize;
    if total > avail && n > 1 {
        let budget = (avail - 30.0 - SEP).max(w_of(&crumbs[n - 1].0));
        let mut used = 0.0f32;
        let mut k = n;
        for i in (0..n).rev() {
            let add = w_of(&crumbs[i].0) + if i == n - 1 { 0.0 } else { SEP };
            if used + add > budget {
                break;
            }
            used += add;
            k = i;
        }
        first = k.min(n - 1);
    }
    let hidden: Vec<(String, PathBuf)> = crumbs[..first].to_vec();
    let visible: Vec<(String, PathBuf)> = crumbs[first..].to_vec();
    let vis_n = visible.len();
    Row(
        Modifier::new(),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            if !hidden.is_empty() {
                overflow_chip(hidden.clone());
                icon(
                    IconName::ChevronRight,
                    11.0,
                    colors.on_surface_variant,
                    Modifier::new().padding_hv(1.0, 0.0),
                );
            }
            for (i, (label, target)) in visible.clone().into_iter().enumerate() {
                crumb(&label, target, i + 1 == vis_n);
                if i + 1 < vis_n {
                    icon(
                        IconName::ChevronRight,
                        11.0,
                        colors.on_surface_variant,
                        Modifier::new().padding_hv(1.0, 0.0),
                    );
                }
            }
        },
    );
}

/// 被折叠层级的入口：点开是一张上级目录菜单。
fn overflow_chip(hidden: Vec<(String, PathBuf)>) {
    let colors = theme_colors();
    let id = ctl::pressable(
        Modifier::new().size(30.0, 24.0),
        4.0,
        true,
        move || {},
        move || {
            ctl::clip_text(
                "…",
                theme::body(colors.on_surface_variant),
                30.0,
                1,
                Modifier::new().height(24.0),
            );
        },
    );
    let anchor = id.clone();
    {
        let h = anchor.clone();
        h.borrow_mut().on_click = Some(Box::new(move || {
            let section = hidden
                .iter()
                .map(|(l, p)| menu::MItem::new(l, menu::Act::Go).at(Some(p.clone())))
                .collect::<Vec<_>>();
            menu::open_below(anchor.clone(), vec![section]);
        }));
    }
}

fn crumb(label: &str, target: PathBuf, last: bool) {
    let colors = theme_colors();
    let fg = if last {
        colors.on_surface
    } else {
        colors.on_surface_variant
    };
    let w = (theme::text_width(label, &theme::body(fg)) + 10.0).min(320.0);
    let t = target.clone();
    let label = label.to_string();
    if last {
        ctl::clip_text(&label, theme::body(fg), w, 0, Modifier::new().height(24.0));
    } else {
        ctl::pressable(
            Modifier::new().size(w, 24.0),
            4.0,
            true,
            move || dispatch(Intent::Navigate(t.clone())),
            move || {
                ctl::clip_text(
                    &label,
                    theme::body(fg),
                    w - 10.0,
                    0,
                    Modifier::new().height(24.0),
                );
            },
        );
    }
}

fn address_field() {
    let st = state::address_state();
    BareTextField(st, "", Modifier::new().fill_max_width());
    // 回车提交要交「框里现在的文本」；模型里的 address_text 是进入编辑那一刻的快照，
    // 读它会拿旧值导航回原目录。
    set_on_submit(st, move || {
        dispatch(Intent::EndAddress {
            apply: true,
            text: st.read_clone(),
        })
    });
}

fn search_box() {
    let colors = theme_colors();
    let st = state::search_state();
    let box_id = add_node(
        Policy::Box(Alignment::CenterStart),
        GlassOrBg(
            Modifier::new()
                .width(220.0)
                .height(30.0)
                .padding_ltrb(8.0, 0.0, 8.0, 0.0),
            glass_spec(),
            colors.surface_container,
            theme::R_FIELD,
        ),
    );
    with_content_scope(box_id.clone(), move || {
        Row(
            Modifier::new(),
            Arrangement::Start,
            CrossAxisAlignment::Center,
            move || {
                BareTextField(st, "搜索", Modifier::new().weight(1.0, false));
                icon(
                    IconName::Search,
                    14.0,
                    colors.on_surface_variant,
                    Modifier::new(),
                );
            },
        );
        // 点框任意处都要进输入态：输入框节点埋在 Row 深处，真实鼠标点击可能落在
        // 外层节点上而不是输入框上，这里像 `ctl::grab_field` 一样把整框的点击
        // 转交给输入框节点（焦点、光标定位都由输入框自己的 on_click 完成）。
        // 必须在内容闭包里做——content scope 是异步子组合，闭包外孩子还没组合出来。
        {
            let field = box_id
                .borrow()
                .children
                .first()
                .and_then(|row| row.borrow().children.first().cloned());
            if let Some(field) = field {
                if state::take_field_focus(state::Field::Search) {
                    dispatch_click_at(field.clone(), 0.0, 0.0);
                    InputSelectAll();
                }
                box_id.borrow_mut().on_click = Some(Box::new(move || {
                    let (fx, fy, fw, fh) = compose::layout::node_abs_rect(field.clone());
                    let (px, py) = compose::layout::last_pointer_global();
                    let lx = (px - fx).clamp(0.0, fw.max(1.0));
                    let ly = (py - fy).clamp(0.0, fh.max(1.0));
                    dispatch_click_at(field.clone(), lx, ly);
                }));
            }
        }
    });
    set_on_submit(st, move || {
        let q = st.read_clone();
        if !q.is_empty() {
            dispatch(Intent::SearchRecursive(q));
        }
    });
}

/// 工具栏前进 / 后退按钮的历史下拉。
fn history_menu(paths: Vec<PathBuf>) -> Vec<Vec<menu::MItem>> {
    let items: Vec<menu::MItem> = paths
        .into_iter()
        .filter(|p| p.exists())
        .map(|p| {
            let label = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned());
            menu::MItem::new(&label, menu::Act::Go).at(Some(p))
        })
        .collect();
    if items.is_empty() {
        Vec::new()
    } else {
        vec![items]
    }
}

// ══════════════════════════════ 主体 ══════════════════════════════

fn body() {
    // 初始比例按常见窗口宽换算：侧栏约 210px，预览约 300px。
    const SIDEBAR_RATIO: f32 = 0.17;
    const LIST_RATIO: f32 = 0.70;
    let show_preview = state::preview_open();
    SplitRow(
        Modifier::new().fill_max_width().weight(1.0, true),
        SIDEBAR_RATIO,
        move || sidebar(),
        move || {
            if show_preview {
                SplitRow(
                    Modifier::new().fill_max_size(),
                    LIST_RATIO,
                    || list_column(),
                    move || preview::pane(),
                );
            } else {
                list_column();
            }
        },
    );
}

fn list_column() {
    Column(
        Modifier::new().fill_max_size(),
        Arrangement::Start,
        CrossAxisAlignment::Stretch,
        move || {
            if let Some(msg) = state::error_text() {
                error_bar(&msg);
            }
            list::list_area();
            if let Some(p) = state::progress_snapshot() {
                dialogs::progress_bar(&p);
            }
        },
    );
}

fn error_bar(msg: &str) {
    let dark = theme_colors().is_dark();
    // 深色下 Material 的浅红底会很刺眼，换一套暗色错误条。
    let (bg, fg) = if dark {
        (Color::hex(0x3B2A2C), Color::hex(0xF0B6B4))
    } else {
        (Color::hex(0xFDE7E9), Color::hex(0x9D232C))
    };
    let text = msg.to_string();
    Row(
        Modifier::new()
            .fill_max_width()
            .height(26.0)
            .background(bg, 0.0)
            .padding_ltrb(12.0, 0.0, 12.0, 0.0),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            icon(IconName::Warning, 14.0, fg, Modifier::new());
            ctl::clip_text_flex(
                &text,
                theme::body(fg),
                0,
                Modifier::new()
                    .weight(1.0, true)
                    .height(26.0)
                    .padding_ltrb(8.0, 0.0, 0.0, 0.0),
            );
        },
    );
}

// ══════════════════════════════ 侧栏 ══════════════════════════════

fn sidebar() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let cur = state::current_path();
    // 侧栏每次重组都重新登记节点；raw 层用的是上一帧完成布局后的矩形。
    TREE_NODES.with(|v| v.borrow_mut().clear());
    Column(
        GlassOrBg(
            Modifier::new()
                .fill_max_width()
                .fill_max_height()
                .padding_ltrb(6.0, 6.0, 6.0, 6.0)
                .VerticalScroll(),
            glass_spec(),
            theme::sidebar_bg(dark),
            0.0,
        ),
        Arrangement::Start,
        CrossAxisAlignment::Stretch,
        move || {
            Spacer(Modifier::new().height(6.0));
            group_label(&t("快速访问"));
            let mut qa: Vec<TreeRow> = places::quick_access()
                .into_iter()
                .map(|(kf, p)| tree_row_data(t(kf.label()), kf.glyph(), p, 0))
                .collect();
            expand_rows(&mut qa);
            for r in &qa {
                tree_row(r);
            }
            // 回收站跟在快速访问之后，与「此电脑」分组分开。
            Spacer(Modifier::new().height(6.0));
            let trash = PathBuf::from(places::TRASH_VIRTUAL);
            side_item(
                &t("回收站"),
                Glyph::Trash,
                &trash,
                places::same_path(&cur, &trash),
            );
            // 主页跟在回收站下方，按普通树节点渲染；节点路径就是真实个人目录。
            let home = places::home_path();
            let mut home_rows = vec![tree_row_data(
                t(KnownFolder::Home.label()),
                KnownFolder::Home.glyph(),
                home,
                0,
            )];
            expand_rows(&mut home_rows);
            for r in &home_rows {
                tree_row(r);
            }
            Spacer(Modifier::new().height(6.0));
            group_label(&t("此电脑"));
            // 分组标题本身已经是「此电脑」，不再重复渲染同名可展开节点；
            // 磁盘卷直接作为一级树节点出现。
            let mut pc: Vec<TreeRow> = places::volumes()
                .into_iter()
                .map(|v| {
                    tree_row_data(
                        places::volume_display_name(&v),
                        v.kind.glyph(),
                        v.root,
                        0,
                    )
                })
                .collect();
            expand_rows(&mut pc);
            for r in &pc {
                tree_row(r);
            }
        },
    );
}

/// 树节点一级的缩进宽度。
const TREE_INDENT: f32 = 14.0;

/// 登记一个可作为拖放目标的侧栏目录。
fn register_tree_target(id: NodeRef, path: &PathBuf) {
    if path.is_dir() {
        TREE_NODES.with(|v| v.borrow_mut().push((id, path.clone())));
    }
}

/// 逻辑坐标是否落在侧栏的某个目录行上。
pub(crate) fn sidebar_drop_target_at(lx: f32, ly: f32) -> Option<PathBuf> {
    TREE_NODES.with(|v| {
        for (id, path) in v.borrow().iter() {
            let (ax, ay, aw, ah) = compose::layout::node_abs_rect(id.clone());
            if lx >= ax && lx <= ax + aw && ly >= ay && ly <= ay + ah {
                return Some(path.clone());
            }
        }
        None
    })
}

/// 拖放高亮变化时只重画侧栏目录行。
pub(crate) fn invalidate_tree_rows() {
    for (id, _) in TREE_NODES.with(|v| v.borrow().iter().cloned().collect::<Vec<_>>()) {
        compose::layout::invalidate_draw_node(id);
    }
}

/// 侧栏导航树扁平化后的一行（可见项）。
struct TreeRow {
    label: String,
    glyph: Glyph,
    path: PathBuf,
    depth: usize,
    is_link: bool,
}

fn tree_row_data(label: String, glyph: Glyph, path: PathBuf, depth: usize) -> TreeRow {
    let is_link = entry::is_link_path(&path);
    TreeRow {
        label,
        glyph,
        path,
        depth,
        is_link,
    }
}

/// 就地展开：对每一行，若处于展开态，就把其子节点插到正后方（深度 +1），
/// 再从头循环处理新插入的行，得到 DFS 前序的可见序列。
/// 组合期只在 Column 作用域里顺序追加节点，避免递归式跨 `with_content_scope`
/// 续写子节点导致的布局错位（内容堆积）。
fn expand_rows(rows: &mut Vec<TreeRow>) {
    let mut i = 0;
    while i < rows.len() {
        let (expanded, depth, path) = {
            let r = &rows[i];
            (
                state::tree_is_expanded(&r.path),
                r.depth + 1,
                r.path.clone(),
            )
        };
        if expanded {
            let mut kids: Vec<TreeRow> = Vec::new();
            if places::same_path(&path, std::path::Path::new(places::THIS_PC)) {
                for v in places::volumes() {
                    kids.push(tree_row_data(
                        places::volume_display_name(&v),
                        v.kind.glyph(),
                        v.root,
                        depth,
                    ));
                }
            } else {
                for (name, p) in places::child_dirs(&path) {
                    kids.push(tree_row_data(name, Glyph::Folder, p, depth));
                }
            }
            rows.splice(i + 1..i + 1, kids);
        }
        i += 1;
    }
}

/// 侧栏导航树的一行：缩进 + 展开箭头 + 图标 + 文本。点箭头展开/折叠，点其余部分进入该目录。
/// 只渲染自身一行，子节点由 `expand_rows` 预先展开成扁平序列后顺序渲染。
fn tree_row(r: &TreeRow) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let cur = state::current_path();
    let path = &r.path;
    let active = places::same_path(&cur, path);
    let expanded = state::tree_is_expanded(path);
    let hovered = remember(|| mutable_state_of(false));
    let is_h = hovered.get();
    let bg = if active {
        theme::selected(true, dark)
    } else if is_h {
        theme::hover(dark)
    } else {
        Color::TRANSPARENT
    };
    let indent = 4.0 + r.depth as f32 * TREE_INDENT;
    let id = add_node(
        Policy::Row {
            arrangement: Arrangement::Start,
            cross: CrossAxisAlignment::Center,
        },
        Modifier::new()
            .fill_max_width()
            .height(theme::SIDE_ITEM_H)
            .background(bg, 4.0)
            .padding_ltrb(indent, 0.0, 6.0, 0.0),
    );
    let p = path.clone();
    let l = r.label.clone();
    let glyph = r.glyph;
    let is_link = r.is_link;
    register_tree_target(id.clone(), path);
    let drop_path = p.clone();
    // 箭头命中区：从行首到缩进 + 箭头宽（18px）为止，其余落在文本/图标上算导航。
    let chev_end = indent + 18.0;
    {
        let h = id.clone();
        let mut n = h.borrow_mut();
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            if list::drop_target_is(&drop_path) && w > 4.0 && h > 4.0 {
                b.fill_rrect(
                    x + 1.0,
                    y + 1.0,
                    w - 2.0,
                    h - 2.0,
                    4.0,
                    colors.primary_container,
                );
                b.stroke_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 4.0, colors.primary, 2.0);
            }
        }));
        let nav = p.clone();
        let tog = p.clone();
        n.on_click = Some(Box::new(move || {
            let (lx, _) = last_click_local();
            if lx < chev_end {
                dispatch(Intent::ToggleTree(tog.clone()));
            } else {
                dispatch(Intent::Navigate(nav.clone()));
            }
        }));
        n.hover_handler = Some(Box::new(move |e| hovered.set(e)));
        let menu_p = p.clone();
        n.on_secondary_click = Some(Box::new(move || {
            let p = menu_p.clone();
            menu::open_at_cursor(vec![vec![
                menu::MItem::new(&t("在新标签中打开"), menu::Act::OpenTab).at(Some(p.clone())),
                menu::MItem::new(&t("在文件资源管理器中显示"), menu::Act::Reveal)
                    .at(Some(p.clone())),
                menu::MItem::new(&t("在终端中打开"), menu::Act::OpenTerminal).at(Some(p.clone())),
                menu::MItem::new(&t("复制路径"), menu::Act::CopyPath).at(Some(p)),
            ]]);
        }));
    }
    let chev = if expanded {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let fg = colors.on_surface_variant;
    with_content_scope(id, move || {
        Box(Modifier::new().width(18.0), Alignment::Center, move || {
            icon(chev, 10.0, fg, Modifier::new())
        });
        Box(Modifier::new().size(16.0, 16.0), Alignment::TopStart, move || {
            icons::entry_icon(glyph, 16.0, Modifier::new());
            if is_link {
                Canvas(Modifier::new().size(16.0, 16.0), move |b, x, y, w, h| {
                    icons::draw_link_badge(b, x, y, w, h, colors);
                });
            }
        });
        ctl::clip_text_flex(
            &l,
            theme::body(colors.on_surface),
            0,
            Modifier::new()
                .weight(1.0, true)
                .padding_ltrb(15.0, 0.0, 0.0, 0.0),
        );
    });
}

fn group_label(text: &str) {
    let colors = theme_colors();
    ctl::clip_text_flex(
        text,
        theme::caption(colors.on_surface_variant),
        0,
        Modifier::new()
            .fill_max_width()
            .height(22.0)
            .padding_ltrb(8.0, 0.0, 0.0, 0.0),
    );
}

fn side_item(label: &str, glyph: Glyph, path: &PathBuf, active: bool) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let hovered = remember(|| mutable_state_of(false));
    let bg = if active {
        theme::selected(true, dark)
    } else if hovered.get() {
        theme::hover(dark)
    } else {
        Color::TRANSPARENT
    };
    let id = add_node(
        Policy::Row {
            arrangement: Arrangement::Start,
            cross: CrossAxisAlignment::Center,
        },
        Modifier::new()
            .fill_max_width()
            .height(theme::SIDE_ITEM_H)
            .background(bg, 4.0)
            .padding_ltrb(8.0, 0.0, 6.0, 0.0),
    );
    let p = path.clone();
    let l = label.to_string();
    register_tree_target(id.clone(), path);
    let drop_path = p.clone();
    {
        let h = id.clone();
        let mut n = h.borrow_mut();
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            if list::drop_target_is(&drop_path) && w > 4.0 && h > 4.0 {
                b.fill_rrect(
                    x + 1.0,
                    y + 1.0,
                    w - 2.0,
                    h - 2.0,
                    4.0,
                    colors.primary_container,
                );
                b.stroke_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 4.0, colors.primary, 2.0);
            }
        }));
        let nav = p.clone();
        n.on_click = Some(Box::new(move || dispatch(Intent::Navigate(nav.clone()))));
        n.hover_handler = Some(Box::new(move |e| hovered.set(e)));
        n.on_secondary_click = Some(Box::new(move || {
            let p = p.clone();
            menu::open_at_cursor(vec![vec![
                menu::MItem::new(&t("在新标签中打开"), menu::Act::OpenTab).at(Some(p.clone())),
                menu::MItem::new(&t("在文件资源管理器中显示"), menu::Act::Reveal)
                    .at(Some(p.clone())),
                menu::MItem::new(&t("在终端中打开"), menu::Act::OpenTerminal).at(Some(p.clone())),
                menu::MItem::new(&t("复制路径"), menu::Act::CopyPath).at(Some(p)),
            ]]);
        }));
    }
    with_content_scope(id, move || {
        icons::entry_icon(glyph, 17.0, Modifier::new());
        ctl::clip_text_flex(
            &l,
            theme::body(colors.on_surface),
            0,
            Modifier::new()
                .weight(1.0, true)
                .padding_ltrb(9.0, 0.0, 0.0, 0.0),
        );
    });
}

// ══════════════════════════════ 状态栏 ══════════════════════════════

fn status_bar() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let left = state::status_text();
    let sel = state::selection_text();
    let space = state::space_text();
    let preview_on = state::preview_open();
    Row(
        GlassOrBg(
            Modifier::new()
                .fill_max_width()
                .height(theme::STATUS_H)
                .padding_ltrb(12.0, 0.0, 12.0, 0.0),
            glass_spec(),
            theme::strip(dark),
            0.0,
        ),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            ctl::clip_text(
                &left,
                theme::caption(colors.on_surface_variant),
                360.0,
                0,
                Modifier::new().height(theme::STATUS_H),
            );
            Spacer(Modifier::new().weight(1.0, false));
            if !sel.is_empty() {
                ctl::clip_text(
                    &sel,
                    theme::caption(colors.on_surface),
                    480.0,
                    2,
                    Modifier::new().height(theme::STATUS_H),
                );
                Spacer(Modifier::new().width(16.0));
            }
            if !space.is_empty() {
                let id = add_node(Policy::Leaf, Modifier::new().size(22.0, 16.0));
                let fg = colors.on_surface_variant;
                id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, _w, h| {
                    b.stroke_rrect(x, y + h * 0.28, 20.0, h * 0.5, 2.0, fg, 1.0);
                }));
                Spacer(Modifier::new().width(6.0));
                ctl::clip_text(
                    &space,
                    theme::caption(colors.on_surface_variant),
                    220.0,
                    0,
                    Modifier::new().height(theme::STATUS_H),
                );
            }
            if preview_on {
                icon(
                    IconName::Info,
                    13.0,
                    colors.on_surface_variant,
                    Modifier::new().padding_ltrb(10.0, 0.0, 0.0, 0.0),
                );
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use compose::foundation::Constraints;
    use compose::layout::{create_root_node, perform_layout};
    use compose::runtime::{Composition, Recomposer, advance_frame};
    use std::fs;

    #[test]
    fn sidebar_drop_target_hits_registered_directory() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("filemgr-side-{stamp}"));
        fs::create_dir_all(&dir).unwrap();

        TREE_NODES.with(|v| v.borrow_mut().clear());
        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        let target = dir.clone();
        comp.set_content(move || {
            let id = compose::layout::BoxNode(Modifier::new().width(120.0).height(20.0), || {});
            register_tree_target(id, &target);
        });
        perform_layout(root.clone(), Constraints::tight(200.0, 200.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(200.0, 200.0));

        assert_eq!(sidebar_drop_target_at(10.0, 10.0), Some(dir.clone()));
        assert_eq!(sidebar_drop_target_at(150.0, 10.0), None);

        TREE_NODES.with(|v| v.borrow_mut().clear());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn split_row_dividers_drag_in_nested_container() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        let left = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = left.clone();
        comp.set_content(move || {
            let sink = sink.clone();
            sink.borrow_mut().clear();
            // 模拟标签页容器偏移：splitter 父节点 x=120，检验绝对坐标换算。
            Box(
                Modifier::new()
                    .padding_ltrb(120.0, 0.0, 0.0, 0.0)
                    .fill_max_size(),
                Alignment::TopStart,
                move || {
                    let sink = sink.clone();
                    SplitRow(
                        Modifier::new().fill_max_width().height(200.0),
                        0.25,
                        move || {
                            let id = compose::layout::BoxNode(
                                Modifier::new().fill_max_size(),
                                || {},
                            );
                            sink.borrow_mut().push(id);
                        },
                        || {},
                    );
                },
            );
        });
        perform_layout(root.clone(), Constraints::tight(1000.0, 200.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(1000.0, 200.0));

        fn find_grab(node: compose::layout::NodeRef) -> Option<compose::layout::NodeRef> {
            if node.borrow().on_press.is_some() {
                return Some(node);
            }
            let kids = node.borrow().children.clone();
            kids.into_iter().find_map(find_grab)
        }
        let divider = find_grab(root.clone()).expect("应能找到分隔条");
        let (dx, dy, dw, dh) = compose::layout::node_abs_rect(divider.clone());
        let px = dx + dw * 0.5;
        let py = dy + dh * 0.5;
        compose::layout::set_last_pointer_global(px, py);
        compose::layout::dispatch_press_down(divider, px, py);

        let mx = 120.0 + 880.0 * 0.5;
        let target = compose::layout::hit_test(root.clone(), mx, py)
            .map(|(t, _, _)| t)
            .unwrap_or_else(|| root.clone());
        assert!(!compose::gesture::dispatch_pointer_move(target, mx, py));
        assert!(compose::layout::drag_move_global(mx, py));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(1000.0, 200.0));

        let panes = left.borrow();
        let newest = panes.last().expect("应有重组后的窗格");
        let (_x, _y, w, _h) = compose::layout::node_abs_rect(newest.clone());
        assert!((420.0..470.0).contains(&w), "嵌套后应按绝对坐标换算，实际 {w}");
    }

    #[test]
    fn address_bar_has_navigation_and_jump_buttons() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(|| address_bar());
        perform_layout(root.clone(), Constraints::tight(1000.0, 60.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(1000.0, 60.0));

        fn clickable_count(node: compose::layout::NodeRef) -> usize {
            let own = usize::from(node.borrow().on_click.is_some());
            let kids = node.borrow().children.clone();
            own + kids.into_iter().map(clickable_count).sum::<usize>()
        }
        assert!(
            clickable_count(root.clone()) >= 6,
            "地址栏应含返回/前进/向上/主页/计算机等可点击按钮"
        );
    }
}
