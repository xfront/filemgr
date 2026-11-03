//! Win11 外壳：标签栏、工具栏、地址栏、侧栏、内容区与状态栏。
//!
//! 五段条带 + 一个可伸缩的主体，都是固定高度的 Row；主体用 weight 吃掉剩余空间，
//! 因此窗口缩放时只有列表与侧栏变化，条带不会跟着抖。

use std::path::PathBuf;

use compose::layout::{
    Alignment, Arrangement, Box, Column, CrossAxisAlignment, DrawBuilder, Modifier, NodeId, Policy,
    Row, Spacer, add_node, viewport_size, with_content_scope,
};
use compose::material::{IconName, icon, theme_colors};
use compose::prelude::Color;
use compose::runtime::{mutableStateOf, remember, with_rt_pub};
use compose_material::widgets::{BareTextField, LazyRow, set_on_submit};

use crate::fs::entry::Glyph;
use crate::fs::places::{self, KnownFolder};
use crate::state;
use super::{ctl, dialogs, icons, list, menu, preview, theme};

thread_local! {
    /// 本轮重组里可见标签页的节点，按 index 记录，供拖拽排序做命中测试。
    static TAB_NODES: std::cell::RefCell<Vec<(usize, NodeId)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// 拖拽中的标签页：`(当前下标, 起点 x, 上次换位时刻)`。
    static TAB_DRAG: std::cell::Cell<Option<(usize, f32, std::time::Instant)>> = const { std::cell::Cell::new(None) };
}

/// 标签页拖拽排序的原始鼠标入口，由 `input` 层在框选之前转发。
///
/// 引擎的点击模型不区分「按下后拖动」，所以只能在 raw 层做：按下记住起点，
/// 横向移动超过阈值才进入拖拽，每越过相邻标签页就换一次位。阈值取 10px，
/// 大于引擎的 `TAP_SLOP`（8px），拖完不会再补一次「选中」点击。
pub fn tab_mouse(ev: &compose::raw_input::RawEvent, win_w: f32) -> bool {
    use compose::raw_input::RawEvent;
    use std::time::Instant;
    let (vw, _) = viewport_size();
    let scale = if vw > 0.0 { win_w / vw } else { 1.0 };
    match ev {
        RawEvent::Press { x, y, button } => {
            // 起点落在哪个标签页上（右端 26px 是关闭按钮，不参与拖拽）。
            TAB_DRAG.set(None);
            if *button != 0 {
                return false;
            }
            let (lx, ly) = (*x / scale, *y / scale);
            if ly > theme::TAB_STRIP_H {
                return false;
            }
            for (i, id) in TAB_NODES.with(|t| t.borrow().clone()) {
                let (ax, ay, aw, _ah) = compose::layout::node_abs_rect(id);
                if lx >= ax && lx <= ax + aw - 26.0 && ly >= ay {
                    TAB_DRAG.set(Some((i, lx, Instant::now())));
                    break;
                }
            }
            false
        }
        RawEvent::Move { x, y } => {
            let Some((idx, start, last_swap)) = TAB_DRAG.get() else { return false };
            let (lx, ly) = (*x / scale, *y / scale);
            if ly > theme::TAB_STRIP_H || (lx - start).abs() < 10.0 {
                return false;
            }
            // 一次移动最多换一格，且要隔开一点，否则换位后的旧矩形会立刻把位置换回去。
            if last_swap.elapsed().as_millis() < 120 {
                return true;
            }
            let Some(id) = TAB_NODES.with(|t| t.borrow().iter().find(|(i, _)| *i == idx).map(|(_, n)| *n))
            else {
                TAB_DRAG.set(None);
                return false;
            };
            let (ax, _ay, aw, _ah) = compose::layout::node_abs_rect(id);
            // 只和紧邻的标签页交换：跨多页的判定在旧矩形下容易抖。
            let n = state::tab_count();
            if lx < ax && idx > 0 {
                state::move_tab(idx, idx - 1);
                TAB_DRAG.set(Some((idx - 1, start, Instant::now())));
            } else if lx > ax + aw && idx + 1 < n {
                state::move_tab(idx, idx + 1);
                TAB_DRAG.set(Some((idx + 1, start, Instant::now())));
            }
            true
        }
        RawEvent::Release { .. } => {
            // 松手一定要放行：引擎靠它收尾按压状态，吞掉会让后续点击失灵。
            TAB_DRAG.set(None);
            false
        }
        _ => false,
    }
}

/// 外壳根节点：五段条带 + 主体，浮层（菜单/对话框/Quick Look）挂在同一作用域。
pub fn shell() {
    let colors = theme_colors();
    let id = add_node(
        Policy::Column { arrangement: Arrangement::Start, cross: CrossAxisAlignment::Stretch },
        Modifier::new().fill_max_size().background(colors.Surface, 0.0),
    );
    with_content_scope(id, move || {
        tab_strip();
        toolbar();
        address_bar();
        body();
        status_bar();
        menu::menu_layer();
        dialogs::dialog_layer();
        preview::quick_look_layer();
    });
}

// ══════════════════════════════ 标签栏 ══════════════════════════════

fn tab_strip() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let count = state::tab_count();
    let active = state::active_index();
    Row(
        Modifier::new()
            .fill_max_width()
            .height(theme::TAB_STRIP_H)
            .background(theme::strip(dark), 0.0)
            .padding_ltrb(8.0, 0.0, 8.0, 0.0),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            ctl::icon_button(IconName::ChevronLeft, 30.0, state::can_back(), || state::back());
            ctl::icon_button(IconName::ChevronRight, 30.0, state::can_forward(), || state::forward());
            ctl::icon_button(IconName::ChevronUp, 30.0, state::can_up(), || state::up());
            Spacer(Modifier::new().width(6.0));
            tab_row(count, active);
            ctl::icon_button(IconName::Add, 28.0, count < 16, || state::new_tab(None));
            let more = ctl::icon_button(IconName::ChevronDown, 24.0, true, move || {});
            let anchor = more;
            with_rt_pub(move |rt| {
                rt.nodes[anchor.index()].on_click = Some(Box::new(move || {
                    let items = (0..state::tab_count())
                        .map(|i| {
                            let t = state::tab_title(i);
                            menu::MItem::new(&t, menu::Act::ActivateTab(i))
                                .check(i == state::active_index())
                        })
                        .collect::<Vec<_>>();
                    menu::open_below(
                        anchor,
                        vec![
                            items,
                            vec![menu::MItem::new("新建标签页", menu::Act::GoTab).hint("Ctrl+T")],
                        ],
                    );
                }));
            });
        },
    );
}

fn tab_row(count: usize, active: usize) {
    TAB_NODES.with(|t| t.borrow_mut().clear());
    let dummy = remember(|| mutableStateOf(usize::MAX));
    LazyRow(
        Modifier::new().weight(1.0, false).height(theme::TAB_STRIP_H - 6.0),
        count,
        dummy,
        theme::TAB_W,
        move |i| tab_item(i, count, active),
    );
}

fn tab_item(i: usize, count: usize, active_i: usize) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let active = i == active_i;
    let title = state::tab_title(i);
    let glyph = state::tab_glyph(i);
    let hovered = remember(|| mutableStateOf(false));
    let bg = if active {
        colors.Surface
    } else if hovered.get() {
        theme::hover(dark)
    } else {
        Color::TRANSPARENT
    };
    let id = add_node(
        Policy::Row { arrangement: Arrangement::Start, cross: CrossAxisAlignment::Center },
        Modifier::new()
            .fill_max_height()
            .background(bg, theme::R_TAB)
            .padding_ltrb(9.0, 0.0, 5.0, 0.0),
    );
    TAB_NODES.with(|t| t.borrow_mut().push((i, id)));
    with_rt_pub(move |rt| {
        let n = &mut rt.nodes[id.index()];
        n.on_click = Some(Box::new(move || state::activate_tab(i)));
        n.hover_handler = Some(Box::new(move |e| hovered.set(e)));
        n.on_middle_click = Some(Box::new(move || state::close_tab(i)));
        n.on_secondary_click = Some(Box::new(move || {
            let tab_path = state::tab_path(i).unwrap_or_default();
            menu::open_at_cursor(vec![
                vec![
                    menu::MItem::new("复制路径", menu::Act::CopyPath).at(Some(tab_path.clone())),
                    menu::MItem::new("在文件资源管理器中打开", menu::Act::OpenExplorer)
                        .at(Some(tab_path.clone())),
                ],
                vec![
                    menu::MItem::new("关闭标签页", menu::Act::CloseTab(i)).if_enabled(count > 1),
                    menu::MItem::new("关闭其他标签页", menu::Act::CloseOthers(i)).if_enabled(count > 1),
                ],
            ]);
        }));
    });
    with_content_scope(id, move || {
        if active {
            add_node(
                Policy::Leaf,
                Modifier::new().width(3.0).height(16.0).background(theme::accent(dark), 1.5),
            );
        }
        icons::entry_icon(glyph, 16.0, Modifier::new());
        ctl::clip_text(
            &title,
            theme::body(colors.on_surface),
            theme::TAB_W - 74.0,
            0,
            Modifier::new().padding_ltrb(7.0, 0.0, 0.0, 0.0),
        );
        tab_close(i, active || hovered.get());
    });
}

fn tab_close(i: usize, shown: bool) {
    let colors = theme_colors();
    let fg = colors.on_surface_variant;
    ctl::pressable(
        Modifier::new().size(20.0, 20.0),
        4.0,
        true,
        move || state::close_tab(i),
        move || {
            if shown {
                icon(IconName::Close, 11.0, fg, Modifier::new());
            }
        },
    );
}

// ══════════════════════════════ 工具栏 ══════════════════════════════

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
    let lab = move |s: &'static str| if labeled { s } else { "" };
    Row(
        Modifier::new()
            .fill_max_width()
            .height(theme::TOOLBAR_H)
            .background(theme::strip(dark), 0.0)
            .padding_ltrb(8.0, 0.0, 8.0, 0.0),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            anchored_button("新建", IconName::Add, !virtual_dir, list::new_menu);
            ctl::vdiv(20.0);
            ctl::tool_button(lab("剪切"), Some(IconName::Edit), has_sel, || state::copy_selection(true));
            ctl::tool_button(lab("复制"), Some(IconName::Copy), has_sel, || state::copy_selection(false));
            ctl::tool_button(
                lab("粘贴"),
                Some(IconName::Save),
                !virtual_dir && has_clip,
                || state::paste(),
            );
            if extras {
                ctl::tool_button("重命名", None, state::selected_count() == 1, || state::rename_focused());
                ctl::tool_button("共享", Some(IconName::Share), false, || {});
            }
            ctl::tool_button(lab("删除"), Some(IconName::Delete), has_sel, || state::delete_selection(false));
            Spacer(Modifier::new().weight(1.0, false));
            anchored_button(lab("排序"), IconName::List, true, list::sort_menu);
            anchored_button(lab("查看"), IconName::Grid, true, list::view_menu);
            anchored_button(lab("筛选器"), IconName::Filter, true, list::filter_menu);
            ctl::tool_button(lab("详细信息"), Some(IconName::Info), true, || state::toggle_preview());
            ctl::vdiv(20.0);
            ctl::icon_button(
                if state::is_dark() { IconName::Sun } else { IconName::Moon },
                30.0,
                true,
                || state::toggle_dark(),
            );
            let overflow = ctl::icon_button(IconName::MoreVert, 30.0, true, move || {});
            let anchor = overflow;
            with_rt_pub(move |rt| {
                rt.nodes[anchor.index()].on_click = Some(Box::new(move || {
                    menu::open_below(anchor, list::blank_menu());
                }));
            });
        },
    );
}

/// 工具栏下拉按钮：先建节点，再把「在自己下方开菜单」挂到它的 on_click 上。
fn anchored_button(
    label: &str,
    ic: IconName,
    enabled: bool,
    build: fn() -> Vec<Vec<menu::MItem>>,
) -> NodeId {
    let id = if enabled {
        ctl::menu_button(label, ic, move || {})
    } else {
        ctl::tool_button(label, None, false, move || {})
    };
    let anchor = id;
    with_rt_pub(move |rt| {
        rt.nodes[anchor.index()].on_click =
            Some(Box::new(move || menu::open_below(anchor, build())));
    });
    id
}

// ══════════════════════════════ 地址栏 ══════════════════════════════

fn address_bar() {
    let colors = theme_colors();
    let editing = state::address_edit();
    Row(
        Modifier::new()
            .fill_max_width()
            .height(theme::ADDR_H)
            .background(colors.Surface, 0.0)
            .padding_ltrb(8.0, 4.0, 8.0, 4.0),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            let box_id = add_node(
                Policy::Box(Alignment::CenterStart),
                Modifier::new()
                    .weight(1.0, true)
                    .height(30.0)
                    .background(colors.surface_container, theme::R_FIELD)
                    .padding_ltrb(6.0, 0.0, 6.0, 0.0),
            );
            with_rt_pub(move |rt| {
                let n = &mut rt.nodes[box_id.index()];
                if !editing {
                    n.on_click = Some(Box::new(|| state::begin_address_edit()));
                }
            });
            with_content_scope(box_id, move || {
                if editing {
                    address_field();
                    if state::take_field_focus(state::Field::Address) {
                        ctl::grab_field(box_id);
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
    // 地址行左右内边距 8+8、搜索框 220 + 间隔 6、地址框自身内边距 6+6。
    let avail = (vw - 254.0).max(220.0);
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
    let anchor = id;
    with_rt_pub(move |rt| {
        rt.nodes[anchor.index()].on_click = Some(Box::new(move || {
            let section = hidden
                .iter()
                .map(|(l, p)| menu::MItem::new(l, menu::Act::Go).at(Some(p.clone())))
                .collect::<Vec<_>>();
            menu::open_below(anchor, vec![section]);
        }));
    });
}

fn crumb(label: &str, target: PathBuf, last: bool) {
    let colors = theme_colors();
    let fg = if last { colors.on_surface } else { colors.on_surface_variant };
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
            move || state::navigate(&t),
            move || {
                ctl::clip_text(&label, theme::body(fg), w - 10.0, 0, Modifier::new().height(24.0));
            },
        );
    }
}

fn address_field() {
    let st = state::address_state();
    BareTextField(st, "", Modifier::new().fill_max_width());
    set_on_submit(st, move || state::end_address_edit(true));
}

fn search_box() {
    let colors = theme_colors();
    let st = state::search_state();
    let box_id = add_node(
        Policy::Box(Alignment::CenterStart),
        Modifier::new()
            .width(220.0)
            .height(30.0)
            .background(colors.surface_container, theme::R_FIELD)
            .padding_ltrb(8.0, 0.0, 8.0, 0.0),
    );
    with_content_scope(box_id, move || {
        Row(
            Modifier::new(),
            Arrangement::Start,
            CrossAxisAlignment::Center,
            move || {
                BareTextField(st, "搜索", Modifier::new().weight(1.0, false));
                icon(IconName::Search, 14.0, colors.on_surface_variant, Modifier::new());
            },
        );
    });
    set_on_submit(st, move || {
        let q = st.read_clone();
        if !q.is_empty() {
            state::search_recursive(q);
        }
    });
}

// ══════════════════════════════ 主体 ══════════════════════════════

fn body() {
    let colors = theme_colors();
    let show_preview = state::preview_open();
    Row(
        Modifier::new().fill_max_width().weight(1.0, true),
        Arrangement::Start,
        CrossAxisAlignment::Stretch,
        move || {
            sidebar();
            add_node(
                Policy::Leaf,
                Modifier::new().width(1.0).fill_max_height().background(colors.outline_variant, 0.0),
            );
            Box(
                Modifier::new().weight(1.0, true),
                Alignment::TopStart,
                move || {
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
                },
            );
            if show_preview {
                add_node(
                    Policy::Leaf,
                    Modifier::new()
                        .width(1.0)
                        .fill_max_height()
                        .background(colors.outline_variant, 0.0),
                );
                preview::pane();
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
    let (vw, _) = viewport_size();
    let avail = (vw - theme::SIDEBAR_W - 90.0).max(160.0);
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
            ctl::clip_text(
                &text,
                theme::body(fg),
                avail,
                0,
                Modifier::new().height(26.0).padding_ltrb(8.0, 0.0, 0.0, 0.0),
            );
        },
    );
}

// ══════════════════════════════ 侧栏 ══════════════════════════════

fn sidebar() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let cur = state::current_path();
    Column(
        Modifier::new()
            .width(theme::SIDEBAR_W)
            .fill_max_height()
            .background(theme::sidebar_bg(dark), 0.0)
            .padding_ltrb(6.0, 6.0, 6.0, 6.0)
            .VerticalScroll(),
        Arrangement::Start,
        CrossAxisAlignment::Stretch,
        move || {
            let home = PathBuf::from(crate::fs::places::HOME_VIRTUAL);
            side_item(
                KnownFolder::Home.label(),
                KnownFolder::Home.glyph(),
                &home,
                places::same_path(&cur, &home),
            );
            Spacer(Modifier::new().height(6.0));
            group_label("快速访问");
            for (kf, p) in places::quick_access() {
                side_item(kf.label(), kf.glyph(), &p, places::same_path(&cur, &p));
            }
            Spacer(Modifier::new().height(6.0));
            group_label("此电脑");
            let pc = PathBuf::from(places::THIS_PC);
            side_item("此电脑", Glyph::Drive, &pc, places::same_path(&cur, &pc));
            for v in places::volumes() {
                drive_item(v, &cur);
            }
            if let Some(p) = places::known_folder_path(KnownFolder::Profile) {
                let name = p
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "用户".to_string());
                side_item(&name, Glyph::Folder, &p, places::same_path(&cur, &p));
            }
        },
    );
}

fn group_label(text: &str) {
    let colors = theme_colors();
    ctl::clip_text(
        text,
        theme::caption(colors.on_surface_variant),
        theme::SIDEBAR_W - 30.0,
        0,
        Modifier::new().height(22.0).padding_ltrb(8.0, 0.0, 0.0, 0.0),
    );
}

fn side_item(label: &str, glyph: Glyph, path: &PathBuf, active: bool) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let hovered = remember(|| mutableStateOf(false));
    let bg = if active {
        theme::selected(true, dark)
    } else if hovered.get() {
        theme::hover(dark)
    } else {
        Color::TRANSPARENT
    };
    let id = add_node(
        Policy::Row { arrangement: Arrangement::Start, cross: CrossAxisAlignment::Center },
        Modifier::new()
            .fill_max_width()
            .height(theme::SIDE_ITEM_H)
            .background(bg, 4.0)
            .padding_ltrb(8.0, 0.0, 6.0, 0.0),
    );
    let p = path.clone();
    let l = label.to_string();
    with_rt_pub(move |rt| {
        let n = &mut rt.nodes[id.index()];
        let nav = p.clone();
        n.on_click = Some(Box::new(move || state::navigate(&nav)));
        n.hover_handler = Some(Box::new(move |e| hovered.set(e)));
        n.on_secondary_click = Some(Box::new(move || {
            let p = p.clone();
            menu::open_at_cursor(vec![vec![
                menu::MItem::new("在新标签页中打开", menu::Act::OpenTab).at(Some(p.clone())),
                menu::MItem::new("在文件资源管理器中显示", menu::Act::Reveal).at(Some(p.clone())),
                menu::MItem::new("在终端中打开", menu::Act::OpenTerminal).at(Some(p.clone())),
                menu::MItem::new("复制路径", menu::Act::CopyPath).at(Some(p)),
            ]]);
        }));
    });
    with_content_scope(id, move || {
        icons::entry_icon(glyph, 17.0, Modifier::new());
        ctl::clip_text(
            &l,
            theme::body(colors.on_surface),
            theme::SIDEBAR_W - 46.0,
            0,
            Modifier::new().padding_ltrb(9.0, 0.0, 0.0, 0.0),
        );
    });
}

fn drive_item(v: places::Volume, cur: &PathBuf) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let name = places::volume_display_name(&v);
    let active = places::same_path(cur, &v.root);
    let glyph = v.kind.glyph();
    let (used, has_disk) = if v.total > 0 {
        (1.0 - (v.free as f32 / v.total as f32), true)
    } else {
        (0.0, false)
    };
    let hovered = remember(|| mutableStateOf(false));
    let bg = if active {
        theme::selected(true, dark)
    } else if hovered.get() {
        theme::hover(dark)
    } else {
        Color::TRANSPARENT
    };
    let id = add_node(
        Policy::Column { arrangement: Arrangement::Center, cross: CrossAxisAlignment::Stretch },
        Modifier::new()
            .fill_max_width()
            .height(theme::SIDE_ITEM_H + 4.0)
            .background(bg, 4.0)
            .padding_ltrb(8.0, 2.0, 8.0, 2.0),
    );
    let root = v.root.clone();
    with_rt_pub(move |rt| {
        let n = &mut rt.nodes[id.index()];
        let nav = root.clone();
        n.on_click = Some(Box::new(move || state::navigate(&nav)));
        n.hover_handler = Some(Box::new(move |e| hovered.set(e)));
        n.on_secondary_click = Some(Box::new(move || {
            let p = root.clone();
            menu::open_at_cursor(vec![vec![
                menu::MItem::new("在新标签页中打开", menu::Act::OpenTab).at(Some(p.clone())),
                menu::MItem::new("在终端中打开", menu::Act::OpenTerminal).at(Some(p.clone())),
                menu::MItem::new("在文件资源管理器中显示", menu::Act::Reveal).at(Some(p)),
            ]]);
        }));
    });
    with_content_scope(id, move || {
        let name = name.clone();
        Row(
            Modifier::new(),
            Arrangement::Start,
            CrossAxisAlignment::Center,
            move || {
                icons::entry_icon(glyph, 16.0, Modifier::new());
                ctl::clip_text(
                    &name,
                    theme::body(colors.on_surface),
                    theme::SIDEBAR_W - 52.0,
                    0,
                    Modifier::new().padding_ltrb(9.0, 0.0, 0.0, 0.0),
                );
            },
        );
        if has_disk {
            let frac = used;
            Box(
                Modifier::new().padding_ltrb(25.0, 2.0, 0.0, 0.0).height(3.0),
                Alignment::CenterStart,
                move || {
                    ctl::fill(
                        Modifier::new().fill_max_width().height(3.0),
                        colors.outline_variant,
                        1.5,
                    );
                    let bar = add_node(
                        Policy::Leaf,
                        Modifier::new()
                            .width((theme::SIDEBAR_W - 50.0) * frac.clamp(0.0, 1.0))
                            .height(3.0)
                            .offset(-25.0, 0.0),
                    );
                    let c = if frac > 0.9 {
                        Color::hex(0xC94A10)
                    } else {
                        theme::accent(dark)
                    };
                    with_rt_pub(move |rt| {
                        rt.nodes[bar.index()].draw =
                            Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
                                b.fill_rrect(x, y, w, h, 1.5, c);
                            }));
                    });
                },
            );
        }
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
        Modifier::new()
            .fill_max_width()
            .height(theme::STATUS_H)
            .background(theme::strip(dark), 0.0)
            .padding_ltrb(12.0, 0.0, 12.0, 0.0),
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
                    300.0,
                    2,
                    Modifier::new().height(theme::STATUS_H),
                );
                Spacer(Modifier::new().width(16.0));
            }
            if !space.is_empty() {
                let id = add_node(Policy::Leaf, Modifier::new().size(22.0, 16.0));
                let fg = colors.on_surface_variant;
                with_rt_pub(move |rt| {
                    rt.nodes[id.index()].draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, _w, h| {
                        b.stroke_rrect(x, y + h * 0.28, 20.0, h * 0.5, 2.0, fg, 1.0);
                    }));
                });
                Spacer(Modifier::new().width(6.0));
                ctl::clip_text(
                    &space,
                    theme::caption(colors.on_surface_variant),
                    260.0,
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
