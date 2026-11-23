//! 文件列表：详细信息 / 图标网格 / 列表三种虚拟化视图。
//!
//! 一行一个 Canvas 节点：图标、类型徽标、四列文本都在一次绘制里完成，
//! 组合成本与可见行数成正比（十万条目录也只组合屏幕内的几十行）。

use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use compose::async_rt::{sleep, spawn};
use compose::layout::{
    Alignment, Arrangement, Column, CrossAxisAlignment, DrawBuilder, Modifier, NodeRef, Policy,
    add_node, last_click_local, node_abs_rect, with_content_scope,
};
use compose::material::{glass_spec, liquid_glass_enabled, theme_colors};
use compose::prelude::Color;
use compose::raw_input::RawEvent;
use compose::runtime::{add_frame_driver, mutableStateOf, remember};
use compose_material::widgets::{
    BareTextField, GlassOrBg, Image, ImageSource, LazyColumn, LazyGrid, active_lazy,
    set_field_accent_selection, set_on_submit,
};

use super::{ctl, icons, input, menu, theme};
use crate::fs::entry::{Category, FsEntry, Glyph};
use crate::fs::format;
use crate::fs::open_with;
use crate::i18n::t;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, ViewMode};

thread_local! {
    /// 点击判定：上一次点击的行、时刻，以及那次点击**之前**该行是否已选中。
    static LAST_CLICK: Cell<Option<(usize, Instant, bool)>> = const { Cell::new(None) };
    /// 待执行改名的令牌：新点击会让旧任务失效，用于在双击窗口内区分打开与改名。
    static RENAME_TOKEN: Cell<u64> = const { Cell::new(0) };
    /// 橡皮筋起点（窗口逻辑坐标），按下即记，超过阈值才真的开始框选。
    static ANCHOR: Cell<Option<(f32, f32)>> = const { Cell::new(None) };
    /// 进行中的橡皮筋矩形；非空时行区会画出蓝色半透明框。
    static BAND: Cell<Option<(f32, f32, f32, f32)>> = const { Cell::new(None) };
    /// 刚结束一次框选：紧随其后的点击回调要跳过，否则选区会被压回单个条目。
    static SUPPRESS: Cell<bool> = const { Cell::new(false) };
    /// 上一次已「滚进视口」的焦点行；只有焦点真的变了才自动滚动，
    /// 否则每帧都强行把焦点行拉回视口会和鼠标滚轮抢滚动，列表卡在选中行。
    static LAST_FOCUS: Cell<Option<usize>> = const { Cell::new(None) };
}

const DOUBLE_CLICK_MS: u64 = 450;

/// 取消尚未触发的改名：任何新点击都会先走这里。
pub(crate) fn cancel_pending_rename() {
    RENAME_TOKEN.set(RENAME_TOKEN.get().wrapping_add(1));
}

/// 延迟一个双击窗口再改名；期间若第二次点击到达会被 `cancel_pending_rename` 取消，
/// 于是双击仍然是打开，慢速第二击才是改名。
fn schedule_rename(row: usize) {
    let Some(path) = state::row_entry(row).map(|e| e.path) else {
        return;
    };
    let token = RENAME_TOKEN.get();
    spawn(async move {
        sleep(Duration::from_millis(DOUBLE_CLICK_MS)).await;
        if RENAME_TOKEN.get() != token {
            return;
        }
        if state::rename_row().is_some()
            || !state::row_is_selected(row)
            || state::row_entry(row).map(|e| e.path) != Some(path)
            || menu::is_open()
            || state::modal_open()
        {
            return;
        }
        dispatch(Intent::BeginRename(row));
    });
}

fn cols() -> [(String, SortCol); 6] {
    [
        (crate::i18n::t("名称"), SortCol::Name),
        (crate::i18n::t("修改日期"), SortCol::Date),
        (crate::i18n::t("类型"), SortCol::Type),
        (crate::i18n::t("权限"), SortCol::Permissions),
        (crate::i18n::t("所有者"), SortCol::Owner),
        (crate::i18n::t("大小"), SortCol::Size),
    ]
}

#[derive(Clone, Copy, PartialEq)]
enum SortCol {
    Name,
    Date,
    Type,
    Permissions,
    Owner,
    Size,
}

pub fn list_area() {
    let colors = theme_colors();
    // 绘制期运行时已被框架借用，不能再调 theme_colors()：颜色必须在组合期取好。
    let band_fill = Color::rgba(colors.primary.r, colors.primary.g, colors.primary.b, 0.16);
    let band_edge = colors.primary;
    let mode = state::view_mode();
    // 玻璃底与内容拆成兄弟节点：选中行重组时不会连带失效玻璃背景，避免闪一下。
    let id = add_node(
        Policy::Box(Alignment::TopStart),
        Modifier::new().fill_max_size(),
    );
    with_content_scope(id.clone(), move || {
        compose::layout::Box(
            GlassOrBg(
                Modifier::new().fill_max_size(),
                glass_spec(),
                colors.Surface,
                0.0,
            ),
            Alignment::TopStart,
            || {},
        );
        Column(
            Modifier::new().fill_max_size(),
            Arrangement::Start,
            CrossAxisAlignment::Stretch,
            move || {
                if mode == ViewMode::Details {
                    header();
                }
                body(mode);
            },
        );
    });
    // 橡皮筋画在列表容器上：一个矩形，比每行各画一段的边框干净。
    let band_host = id.clone();
    {
        let mut n = band_host.borrow_mut();
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            let Some((x0, y0, x1, y1)) = BAND.get() else {
                return;
            };
            let (l, t) = (x0.max(x), y0.max(y));
            let (r, bo) = (x1.min(x + w), y1.min(y + h));
            if r <= l || bo <= t {
                return;
            }
            b.fill_rect(l, t, r - l, bo - t, band_fill);
            b.stroke_rrect(l, t, r - l, bo - t, 0.0, band_edge, 1.0);
        }));
        n.on_click = Some(Box::new(move || {
            // 空白处单击清空选区；框选收尾的那一下由 SUPPRESS 挡掉。
            if take_suppress() {
                return;
            }
            dispatch(Intent::ClearSelection);
        }));
        n.on_secondary_click = Some(Box::new(move || {
            // 空白处右键作用于当前目录，先清掉旧选区再弹菜单。
            dispatch(Intent::ClearSelection);
            menu::open_at_cursor(blank_menu());
        }));
    }
}

/// 列头：一整条 Canvas，点击按 x 命中列 → 排序（Win11 行为）。
fn header() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let accent = colors.primary;
    let sort = state::sort_spec();
    let id = add_node(
        Policy::Leaf,
        GlassOrBg(
            Modifier::new()
                .fill_max_width()
                .height(theme::HEADER_H),
            glass_spec(),
            theme::strip(dark),
            0.0,
        ),
    );
    let marks = [
        sort.key == crate::fs::entry::SortKey::Name,
        sort.key == crate::fs::entry::SortKey::Modified,
        sort.key == crate::fs::entry::SortKey::Type,
        sort.key == crate::fs::entry::SortKey::Permissions,
        sort.key == crate::fs::entry::SortKey::Owner,
        sort.key == crate::fs::entry::SortKey::Size,
    ];
    let asc = sort.asc;
    let fg = colors.on_surface_variant;
    let head = theme::caption(fg);
    {
        let h = id.clone();
        let mut n = h.borrow_mut();
        n.on_click = Some(Box::new(move || {
            let (lx, _) = last_click_local();
            let (_ax, _ay, w, _) = node_abs_rect(id.clone());
            dispatch(Intent::SortBy(match column_at(lx, w) {
                SortCol::Name => crate::fs::entry::SortKey::Name,
                SortCol::Date => crate::fs::entry::SortKey::Modified,
                SortCol::Type => crate::fs::entry::SortKey::Type,
                SortCol::Permissions => crate::fs::entry::SortKey::Permissions,
                SortCol::Owner => crate::fs::entry::SortKey::Owner,
                SortCol::Size => crate::fs::entry::SortKey::Size,
            }));
        }));
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            let ty = y + (h - 14.0) * 0.5;
            let right = x + w - theme::ROW_PAD_R - theme::VIEW_PAD_X;
            let size_x = right - theme::COL_SIZE_W;
            let owner_x = size_x - theme::COL_OWNER_W;
            let perm_x = owner_x - theme::COL_PERM_W;
            let type_x = perm_x - theme::COL_TYPE_W;
            let date_x = type_x - theme::COL_DATE_W;
            let xs = [
                x + theme::VIEW_PAD_X + theme::NAME_X - 4.0,
                date_x,
                type_x + 6.0,
                perm_x + 6.0,
                owner_x + 6.0,
                size_x + 6.0,
            ];
            let labels = cols();
            for (i, (label, _)) in labels.iter().enumerate() {
                b.draw_text(xs[i], ty, label, &head, 200.0);
                if marks[i] {
                    let cx = xs[i] + measure(label, &head) + 6.0;
                    let cy = y + h * 0.5;
                    if asc {
                        b.line(cx, cy + 3.0, cx, cy - 3.0, accent, 1.4);
                        b.line(cx - 2.6, cy - 0.6, cx, cy - 3.4, accent, 1.4);
                        b.line(cx + 2.6, cy - 0.6, cx, cy - 3.4, accent, 1.4);
                    } else {
                        b.line(cx, cy - 3.0, cx, cy + 3.0, accent, 1.4);
                        b.line(cx - 2.6, cy + 0.6, cx, cy + 3.4, accent, 1.4);
                        b.line(cx + 2.6, cy + 0.6, cx, cy + 3.4, accent, 1.4);
                    }
                }
            }
        }));
    }
}

fn column_at(lx: f32, w: f32) -> SortCol {
    let right = w - theme::ROW_PAD_R - theme::VIEW_PAD_X;
    let size_x = right - theme::COL_SIZE_W;
    let owner_x = size_x - theme::COL_OWNER_W;
    let perm_x = owner_x - theme::COL_PERM_W;
    let type_x = perm_x - theme::COL_TYPE_W;
    let date_x = type_x - theme::COL_DATE_W;
    if lx < date_x {
        SortCol::Name
    } else if lx < type_x {
        SortCol::Date
    } else if lx < perm_x {
        SortCol::Type
    } else if lx < owner_x {
        SortCol::Permissions
    } else if lx < size_x {
        SortCol::Owner
    } else {
        SortCol::Size
    }
}

fn body(mode: ViewMode) {
    // 框架的 Lazy 控件会把点中的索引写进 `selected`，并用 M3 的 secondary_container
    // 铺底。我们有自己的选中模型（多选 + 主题色），所以行底一律铺不透明的 Surface 盖住。
    let dummy = remember(|| mutableStateOf(usize::MAX));
    let count = state::row_count();
    let modifier = Modifier::new().fill_max_width().weight(1.0, true);
    match mode {
        ViewMode::Details | ViewMode::List => {
            LazyColumn(modifier, count, dummy, theme::ROW_H, move |k| {
                row(k, mode, theme::ROW_H)
            });
        }
        ViewMode::LargeIcons | ViewMode::MediumIcons => {
            let (cw, ch) = mode.cell();
            let cols = grid_cols(cw).max(1);
            LazyGrid(modifier, count, cols, dummy, (cw, ch), move |k| {
                grid_cell(k, mode)
            });
        }
    }
    remember(|| add_frame_driver(keep_focus_visible));
    if count == 0 {
        empty_state();
    }
}

/// 网格一行几列：用视口宽近似列表可用宽（侧栏/预览面板固定）。
fn grid_cols(cell_w: f32) -> usize {
    let (vw, _) = compose::layout::viewport_size();
    let mut avail = vw - theme::SIDEBAR_W - 44.0;
    if state::preview_open() {
        avail -= theme::PREVIEW_W + 2.0;
    }
    ((avail / cell_w).floor() as usize).max(1)
}

/// 橡皮筋框选的鼠标事件入口（由 `input` 层转发原始事件）。
///
/// 引擎的点击模型不带修饰键也不区分「按下后拖动」，所以框选只能在 raw 层自己做：
/// 按下先记锚点，移动超过阈值才开框，拖动期间吞掉 Move 事件避免行悬停抖动。
/// 返回 `true` 表示事件已被消费。`win_w` 是窗口物理宽，用来换算逻辑坐标。
pub fn marquee_mouse(ev: &RawEvent, win_w: f32) -> bool {
    let Some(lazy) = active_lazy() else {
        return false;
    };
    let (vw, _) = compose::layout::viewport_size();
    let scale = if vw > 0.0 { win_w / vw } else { 1.0 };
    match ev {
        RawEvent::Press { x, y, button } => {
            SUPPRESS.set(false);
            ANCHOR.set(None);
            // 上一次拖拽若没收到 Release（鼠标被别的应用抢走），残留的框会吞掉接下来的点击。
            if BAND.take().is_some() {
                lazy.invalidate();
            }
            if *button != 0 || blocked() {
                return false;
            }
            let (lx, ly) = (*x / scale, *y / scale);
            let (ax, ay, aw, ah) = lazy.rect();
            // 右缘 12px 是 compose 内置滚动条，框选不抢它的位置。
            if lx >= ax && lx <= ax + aw - 14.0 && ly >= ay && ly <= ay + ah {
                ANCHOR.set(Some((lx, ly)));
            }
            false
        }
        RawEvent::Move { x, y } => {
            let Some((ax, ay)) = ANCHOR.get() else {
                return false;
            };
            let (lx, ly) = (*x / scale, *y / scale);
            if BAND.get().is_none() && (lx - ax).abs().max((ly - ay).abs()) < 4.0 {
                return false;
            }
            let rect = (ax.min(lx), ay.min(ly), ax.max(lx), ay.max(ly));
            BAND.set(Some(rect));
            dispatch(Intent::Marquee {
                paths: rows_in(rect),
                add: input::mods().0,
            });
            lazy.invalidate();
            true
        }
        RawEvent::Release { button, .. } => {
            ANCHOR.set(None);
            if *button != 0 || BAND.get().is_none() {
                return false;
            }
            // 松手事件不带可靠坐标（光标位置只在 Move 里更新），选区以最后一次 Move 为准。
            BAND.set(None);
            SUPPRESS.set(true);
            lazy.invalidate();
            false
        }
        _ => false,
    }
}

/// 有浮层/编辑框在接管输入时不开框。
fn blocked() -> bool {
    state::modal_open() || menu::is_open() || state::address_edit() || state::rename_row().is_some()
}

/// 框选收尾的那一下点击只用来吞事件：否则引擎会把选区压回落点上的单个条目。
fn take_suppress() -> bool {
    SUPPRESS.replace(false)
}

/// 命中矩形的条目路径。索引命中由 compose-rs 的 `LazyListHandle` 统一计算，
/// 这里只把可见行索引映射回文件条目。
fn rows_in(rect: (f32, f32, f32, f32)) -> Vec<PathBuf> {
    let Some(lazy) = active_lazy() else {
        return Vec::new();
    };
    lazy.items_in_rect(rect, state::row_count())
        .into_iter()
        .filter_map(|i| state::row_entry(i).map(|e| e.path.clone()))
        .collect()
}

/// 详情行与网格格子共用的点击语义：选中 / 双击打开 / 延时改名。
fn handle_file_click(row: usize, path: PathBuf, is_dir: bool) {
    let (ctrl, shift, _) = input::mods();
    // 改名态下点任何项 = 提交并退出，不再叠加选中/打开/改名。
    if let Some(r) = state::rename_row() {
        let text = state::rename_text().read_clone();
        dispatch(Intent::CommitRename { row: r, name: text });
        let _ = LAST_CLICK.take();
        cancel_pending_rename();
        return;
    }
    if take_suppress() {
        return;
    }
    cancel_pending_rename();
    // 必须在 ClickRow 之前读：改名判定要的是点击前是否已选中。
    let selected_before = state::row_is_selected(row);
    dispatch(Intent::ClickRow {
        row,
        ctrl,
        shift,
    });
    if ctrl || shift {
        let _ = LAST_CLICK.take();
        return;
    }
    match classify_click(row, selected_before) {
        ClickAction::Select => {}
        ClickAction::Rename => schedule_rename(row),
        ClickAction::Open => {
            if is_dir {
                dispatch(Intent::Navigate(path));
            } else {
                dispatch(Intent::Open { path, is_dir });
            }
        }
    }
}

fn row(k: usize, mode: ViewMode, extent: f32) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let Some(e) = state::row_entry(k) else { return };
    let sel = state::row_is_selected(k);
    let foc = state::row_is_focused(k);
    let renaming = state::rename_row() == Some(k);
    let hovered = remember(|| mutableStateOf(false));
    let is_h = hovered.get();
    let bg = if sel {
        theme::selected(!renaming && !state::address_edit(), dark)
    } else if is_h {
        theme::hover(dark)
    } else if liquid_glass_enabled() {
        Color::TRANSPARENT
    } else {
        colors.Surface
    };
    let box_id = add_node(
        Policy::Box(Alignment::CenterStart),
        if foc {
            Modifier::new()
                .fill_max_width()
                .height(extent)
                .background(bg, 4.0)
                .border(1.0, theme::focus_ring(dark), 4.0)
        } else {
            Modifier::new()
                .fill_max_width()
                .height(extent)
                .background(bg, 4.0)
        },
    );
    let e2 = e.clone();
    with_content_scope(box_id, move || {
        let leaf = add_node(Policy::Leaf, Modifier::new().fill_max_size());
        paint_row(leaf, &e2, k, mode, colors, hovered, renaming);
        if renaming {
            rename_field(k, mode);
        }
    });
}

/// 行绘制 + 交互（单击选中 / 双击打开 / 右键菜单）。
fn paint_row(
    leaf: NodeRef,
    e: &FsEntry,
    k: usize,
    mode: ViewMode,
    colors: compose::material::ColorScheme,
    hovered: compose::runtime::MutableState<bool>,
    renaming: bool,
) {
    let g = icons::glyph_for(e);
    let name = e.name.clone();
    let path = e.path.clone();
    let is_dir = e.is_dir;
    let type_text = e.type_name();
    let date_text = format::format_mtime(e.mtime_ms);
    let owner_text = e.owner.clone();
    let perm_text = e.permissions.clone();
    let size_text = if e.virtual_item {
        String::new()
    } else if e.is_dir && !e.size_known {
        String::new()
    } else {
        format::human_size(e.size, e.is_dir)
    };
    let cut = state::is_cut(&path);
    // 剪切板里的项半透明显示（和 explorer 一致），粘贴完成后恢复。
    let alpha = if cut { 0.45 } else { 1.0 };
    let fg = colors.on_surface.with_alpha(alpha);
    let sub = colors.on_surface_variant.with_alpha(alpha);
    let name_st = theme::body(fg);
    let sub_st = theme::body(sub);
    let link = e.is_link;
    let id = leaf;
    {
        let h = id.clone();
        let mut n = h.borrow_mut();
        let click_path = path.clone();
        n.on_click = Some(Box::new(move || {
            handle_file_click(k, click_path.clone(), is_dir);
        }));
        let menu_path = path.clone();
        n.on_secondary_click = Some(Box::new(move || {
            let (ctrl, _, _) = input::mods();
            cancel_pending_rename();
            if !ctrl || !state::row_is_selected_path(&menu_path) {
                dispatch(Intent::SelectPath(menu_path.clone()));
            }
            menu::open_at_cursor(file_menu(&menu_path));
        }));
        n.hover_handler = Some(Box::new(move |enter| hovered.set(enter)));
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            let icon_s = 16.0f32;
            let iy = y + (h - icon_s) * 0.5;
            let icon_x = x + theme::VIEW_PAD_X;
            icons::draw(b, icon_x, iy, icon_s, icon_s, g, colors);
            if link {
                icons::draw_link_badge(b, icon_x, iy, icon_s, icon_s, colors);
            }
            if cut {
                // 图标没有透明度参数，用 Explorer 传统的虚线框表示「待移动」。
                dashed_rect(b, x + 4.0, y + 3.0, w - 8.0, h - 6.0, sub);
            }
            let right = x + w - theme::ROW_PAD_R - theme::VIEW_PAD_X;
            let text_x = x + theme::VIEW_PAD_X + theme::NAME_X;
            let (name_x, name_avail, ty) = match mode {
                ViewMode::Details => {
                    let date_x = right
                        - theme::COL_SIZE_W
                        - theme::COL_OWNER_W
                        - theme::COL_PERM_W
                        - theme::COL_TYPE_W
                        - theme::COL_DATE_W;
                    (
                        text_x,
                        (date_x - 12.0 - text_x).max(20.0),
                        y + (h - 15.0) * 0.5,
                    )
                }
                ViewMode::List => (
                    text_x,
                    (right - text_x).max(20.0),
                    y + (h - 15.0) * 0.5,
                ),
                _ => (
                    text_x,
                    (right - text_x).max(20.0),
                    y + (h - 15.0) * 0.5,
                ),
            };
            let shown = theme::ellipsize(&name, &name_st, name_avail);
            // 改名时名字交给输入框的蓝底白字选区，行本身不再画白框。
            if !renaming {
                if link {
                    b.stroke_rrect(
                        name_x - 2.0,
                        ty - 1.5,
                        measure(&shown, &name_st) + 4.0,
                        16.0,
                        2.0,
                        sub,
                        1.0,
                    );
                }
                b.draw_text(name_x, ty, &shown, &name_st, name_avail);
            }
            if mode == ViewMode::Details {
                let size_x = right - theme::COL_SIZE_W;
                let owner_x = size_x - theme::COL_OWNER_W;
                let perm_x = owner_x - theme::COL_PERM_W;
                let type_x = perm_x - theme::COL_TYPE_W;
                let date_x = type_x - theme::COL_DATE_W;
                b.draw_text(date_x, ty, &date_text, &sub_st, theme::COL_DATE_W - 8.0);
                b.draw_text(
                    type_x + 6.0,
                    ty,
                    &type_text,
                    &sub_st,
                    theme::COL_TYPE_W - 14.0,
                );
                b.draw_text(
                    perm_x + 6.0,
                    ty,
                    &perm_text,
                    &sub_st,
                    theme::COL_PERM_W - 12.0,
                );
                b.draw_text(
                    owner_x + 6.0,
                    ty,
                    &owner_text,
                    &sub_st,
                    theme::COL_OWNER_W - 12.0,
                );
                let sw = measure(&size_text, &sub_st);
                b.draw_text(right - sw, ty, &size_text, &sub_st, sw + 2.0);
            }
        }));
    }
}

/// 一次点击的语义：选中 / 打开（从未选中项起手的快双击）/ 改名（点已选中项）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClickAction {
    Select,
    Open,
    Rename,
}

/// 判定点击意图。`selected_before` 是本次点击**之前**该项是否已选中，
/// 必须在派发 `ClickRow` 之前读取，否则选中态已被改写。
///
/// - 同一项在双击窗口内的第二下：一律打开（无论第一下之前是否已选中）。
/// - 已选中项且不在双击窗口内：改名（延时触发，见 `schedule_rename`）。
/// - 未选中项：只选中。
fn classify_click(k: usize, selected_before: bool) -> ClickAction {
    let now = Instant::now();
    let (same, quick) = match LAST_CLICK.get() {
        Some((last_k, last_t, _)) => (
            last_k == k,
            now.duration_since(last_t) < Duration::from_millis(DOUBLE_CLICK_MS),
        ),
        None => (false, false),
    };
    LAST_CLICK.set(Some((k, now, selected_before)));
    if same && quick {
        ClickAction::Open
    } else if selected_before {
        ClickAction::Rename
    } else {
        ClickAction::Select
    }
}
fn measure(text: &str, style: &compose::layout::TextStyle) -> f32 {
    compose::layout::measure_text_with_measurer(text, style).0
}

/// 虚线矩形：剪切项的「待移动」标记（DrawBuilder 没有 dash 图元，只能逐段画）。
fn dashed_rect(b: &mut DrawBuilder, x: f32, y: f32, w: f32, h: f32, c: Color) {
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let mut p = x;
    while p < x + w {
        let e = (p + 3.0).min(x + w);
        b.line(p, y, e, y, c, 1.0);
        b.line(p, y + h, e, y + h, c, 1.0);
        p += 6.0;
    }
    let mut p = y;
    while p < y + h {
        let e = (p + 3.0).min(y + h);
        b.line(x, p, x, e, c, 1.0);
        b.line(x + w, p, x + w, e, c, 1.0);
        p += 6.0;
    }
}

/// 网格图标边长（缩略图比矢量图标再大一档）。
fn grid_icon_side(mode: ViewMode, thumb: bool) -> f32 {
    match mode {
        ViewMode::LargeIcons if thumb => 60.0,
        ViewMode::LargeIcons => 52.0,
        ViewMode::MediumIcons => 34.0,
        _ => 0.0,
    }
}

/// 图标距单元格顶部的位置。把图标尽量上移来拉开与文件名的间距，
/// 文件名位置保持在已验证可见的范围内，不能再往下推，否则会被单元格裁掉。
fn grid_icon_top(mode: ViewMode) -> f32 {
    match mode {
        ViewMode::LargeIcons => 2.0,
        ViewMode::MediumIcons => 0.0,
        _ => 0.0,
    }
}

/// 文件名（及行内编辑框）距单元格顶部的位置。
/// 必须留在图标下方且离底边足够远，之前 76/54 太靠下，实际渲染里看不见。
fn grid_name_top(mode: ViewMode) -> f32 {
    match mode {
        ViewMode::LargeIcons => 64.0,
        ViewMode::MediumIcons => 48.0,
        _ => 0.0,
    }
}

/// 网格的一个单元格；行的排布与虚拟滚动由 compose-rs 的 `LazyGrid` 负责。
fn grid_cell(idx: usize, mode: ViewMode) {
    // 先确认条目存在再建节点：否则最后一行凑不满宽度时会留下一个只有底色的空格。
    let Some(e) = state::row_entry(idx) else {
        return;
    };
    let colors = theme_colors();
    let renaming = state::rename_row() == Some(idx);
    let cell_bg = if state::row_is_selected(idx) {
        theme::selected(!state::address_edit(), colors.is_dark())
    } else if liquid_glass_enabled() {
        // 网格格子的实色底会把下面 GlassOrBg 的毛玻璃整个盖住；
        // 玻璃模式下让普通格子透明，只保留选中态高亮。
        Color::TRANSPARENT
    } else {
        colors.Surface
    };
    let node = add_node(
        Policy::Box(Alignment::TopStart),
        Modifier::new()
            .fill_max_size()
            .background(cell_bg, 4.0)
            .padding_ltrb(4.0, 3.0, 4.0, 3.0),
    );
    let g = icons::glyph_for(&e);
    let name = e.name.clone();
    let path = e.path.clone();
    let is_dir = e.is_dir;
    let is_link = e.is_link;
    let cut = state::is_cut(&path);
    let fg = colors.on_surface.with_alpha(if cut { 0.45 } else { 1.0 });
    let st = theme::caption(fg);
    // 大图标视图下图片文件用真实缩略图（material 的 Image 控件后台解码 + GPU 纹理），
    // 其余仍走矢量图标。缩略图区比矢量图标略大，名称基线随之调整。
    let thumb = mode == ViewMode::LargeIcons && !is_dir && g == Glyph::Picture;
    let area = grid_icon_side(mode, thumb);
    let thumb_path = path.clone();
    let i = idx;
    {
        let mut n = node.borrow_mut();
        let click_path = path.clone();
        n.on_click = Some(Box::new(move || {
            handle_file_click(i, click_path.clone(), is_dir);
        }));
        let menu_path = path.clone();
        n.on_secondary_click = Some(Box::new(move || {
            cancel_pending_rename();
            dispatch(Intent::SelectPath(menu_path.clone()));
            menu::open_at_cursor(file_menu(&menu_path));
        }));
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            if cut {
                dashed_rect(b, x + 6.0, y + 5.0, w - 12.0, h - 10.0, fg);
            }
            let icon_top = grid_icon_top(mode);
            // 绘制回调拿到的是节点绝对坐标：相对偏移必须加上 y，否则文字会画到窗口顶部。
            let name_y = y + grid_name_top(mode);
            let inner_w = (w - 2.0 * theme::VIEW_PAD_X).max(20.0);
            let inner_x = x + theme::VIEW_PAD_X;
            if !thumb {
                let ix = inner_x + (inner_w - area) * 0.5;
                icons::draw(b, ix, y + icon_top, area, area, g, colors);
                if is_link {
                    icons::draw_link_badge(b, ix, y + icon_top, area, area, colors);
                }
            }
            // 改名时由输入框自己绘制蓝底白字选区，不再画白色边框框。
            if !renaming {
                let avail = inner_w - 6.0;
                let shown = theme::ellipsize(&name, &st, avail);
                let tw = measure(&shown, &st);
                b.draw_text(inner_x + (inner_w - tw) * 0.5, name_y, &shown, &st, avail);
            }
        }));
    }
    // 编辑框必须先挂：ctl::grab_field 取第一个孩子，缩略图宿主排在后面会误抢焦点。
    if renaming {
        with_content_scope(node.clone(), move || rename_field(idx, mode));
    }
    if thumb {
        let ts = area;
        let top = grid_icon_top(mode);
        with_content_scope(node, move || {
            let host = add_node(
                Policy::Box(Alignment::TopCenter),
                Modifier::new()
                    .fill_max_size()
                    .padding_ltrb(theme::VIEW_PAD_X, top, theme::VIEW_PAD_X, 0.0),
            );
            let p = thumb_path.clone();
            with_content_scope(host, move || {
                Image(Modifier::new().size(ts, ts), ImageSource::File(p.clone()));
            });
        });
    }
}

fn rename_field(k: usize, mode: ViewMode) {
    let st = state::rename_text();
    // 重命名框用目标样式：实心主色底 + 白色选中文字，不画额外白框。
    set_field_accent_selection(st.clone(), true);
    let grid = !matches!(mode, ViewMode::Details | ViewMode::List);
    let node = if grid {
        // 与绘制出的名称位置对齐，编辑框略高于文字基线。
        let top = grid_name_top(mode) - 2.0;
        add_node(
            Policy::Box(Alignment::TopCenter),
            Modifier::new()
                .fill_max_size()
                .padding_ltrb(theme::VIEW_PAD_X, top, theme::VIEW_PAD_X, 4.0),
        )
    } else {
        add_node(
            Policy::Box(Alignment::CenterStart),
            Modifier::new().fill_max_size().padding_ltrb(
                theme::NAME_X - 2.0 + theme::VIEW_PAD_X,
                2.0,
                theme::RENAME_RIGHT + theme::VIEW_PAD_X,
                2.0,
            ),
        )
    };
    with_content_scope(node.clone(), move || {
        BareTextField(st.clone(), "", Modifier::new().fill_max_width());
        let row = k;
        set_on_submit(st, move || {
            let text = state::rename_text().read_clone();
            dispatch(Intent::CommitRename { row, name: text });
        });
    });
    if state::take_field_focus(state::Field::Rename) {
        ctl::grab_field(node);
    }
}

/// 键盘导航时把焦点行滚进视口；滚动几何由 compose-rs 句柄统一负责。
fn keep_focus_visible() {
    if state::row_count() == 0 {
        LAST_FOCUS.set(None);
        return;
    }
    let row = state::focus_row_index();
    // 焦点没变（比如鼠标滚轮在滚）就别插手，否则会把焦点行强行滚回视口。
    if LAST_FOCUS.get() == Some(row) {
        return;
    }
    let Some(lazy) = active_lazy() else { return };
    let Some((_, content, view)) = lazy.metrics() else {
        return;
    };
    // 重组中途视口/内容高度还是 0，此时算滚动会把列表莫名其妙滚走；下一帧再试。
    if view <= 0.0 || content <= 0.0 {
        return;
    }
    // 视口就绪、本轮由我们接管：无论是否需要滚动都记账，之后滚轮就能自由滚动。
    LAST_FOCUS.set(Some(row));
    lazy.scroll_index_into_view(row);
}

/// 空目录 / 搜索无结果 / 读取失败的居中提示。
/// 空列表占位：读取中 / 搜索中不能写成「此文件夹为空」，否则会误导成目录真没内容。
fn empty_state() {
    let colors = theme_colors();
    let msg = match state::error_text() {
        Some(e) => e,
        None if state::search_running() => "正在搜索…".to_string(),
        None if state::in_search() || !state::query().is_empty() => {
            "没有与搜索条件匹配的项目".to_string()
        }
        None if state::is_loading() => "正在读取…".to_string(),
        _ => "此文件夹为空".to_string(),
    };
    let id = add_node(Policy::Leaf, Modifier::new().fill_max_width().height(120.0));
    let st = theme::body(colors.on_surface_variant);
    id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, _h| {
        let tw = measure(&msg, &st);
        b.draw_text(x + (w - tw) * 0.5, y + 24.0, &msg, &st, tw);
    }));
}

// ══════════════════════════════ 右键菜单 ══════════════════════════════

use crate::fs::entry::SortKey;
use menu::{Act, MItem, SortAct};

/// 文件/文件夹右键菜单。
pub fn file_menu(path: &PathBuf) -> Vec<Vec<MItem>> {
    let e = state::entry_at(path);
    let is_dir = e
        .as_ref()
        .map(|x| x.is_dir)
        .unwrap_or_else(|| path.is_dir());
    let multi = state::selected_count() > 1;
    let mut targets = state::selected_paths();
    if targets.is_empty() {
        targets.push(path.clone());
    }
    let all_files = if multi {
        targets.iter().all(|p| !p.is_dir())
    } else {
        !is_dir
    };
    let mut open_with_children = Vec::new();
    if all_files {
        let default_id = open_with::common_extension(&targets)
            .and_then(|ext| state::default_open_with(&ext));
        let mut apps = Vec::new();
        for app in open_with::candidates(&targets).into_iter().take(8) {
            let label = if default_id.as_ref() == Some(&app.id) {
                format!("{} · {}", app.label, t("当前默认"))
            } else {
                app.label.clone()
            };
            apps.push(MItem::new(&label, Act::OpenWithApp(app)).at(Some(path.clone())));
        }
        open_with_children.push(apps);
        open_with_children.push(vec![
            MItem::new(&t("选择其他应用…"), Act::OpenWith).at(Some(path.clone())),
        ]);
    }
    let in_trash = state::current_path().to_string_lossy() == crate::fs::places::TRASH_VIRTUAL;
    let top = vec![
        MItem::new(&t("打开"), Act::Open)
            .hint("Enter")
            .at(Some(path.clone())),
        MItem::new(&t("打开方式"), Act::OpenWith)
            .if_enabled(all_files)
            .at(Some(path.clone()))
            .submenu(open_with_children),
        MItem::new(&t("在新建标签中打开"), Act::OpenTab)
            .if_enabled(is_dir)
            .at(Some(path.clone())),
        MItem::new(&t("重命名"), Act::Rename)
            .hint("F2")
            .at(Some(path.clone())),
    ];
    let mut edit = if in_trash {
        vec![
            MItem::new(&t("还原"), Act::Restore),
            MItem::new(&t("永久删除"), Act::DeletePerm).hint("Shift+Del"),
        ]
    } else {
        vec![
            MItem::new(&t("剪切"), Act::Cut).hint("Ctrl+X"),
            MItem::new(&t("复制"), Act::Copy).hint("Ctrl+C"),
            MItem::new(&t("粘贴"), Act::Paste)
                .if_enabled(state::has_clipboard())
                .hint("Ctrl+V"),
            MItem::new(&t("删除"), Act::Delete).hint("Del"),
            MItem::new(&t("永久删除"), Act::DeletePerm).hint("Shift+Del"),
        ]
    };
    if multi && !in_trash {
        edit.remove(2);
    }
    let mut tools = vec![
        MItem::new(&t("在文件资源管理器中显示"), Act::OpenExplorer),
        MItem::new(&t("在终端中打开"), Act::OpenTerminal),
        MItem::new(&t("复制文件路径"), Act::CopyPath),
        MItem::new(&t("属性"), Act::Props)
            .hint("Alt+Enter")
            .at(Some(path.clone())),
    ];
    if !is_dir {
        tools.insert(0, MItem::new(&t("快速预览"), Act::QuickLook).hint("空格"));
    }
    // 计算大小走后台递归统计，目录和多选目录同样适用。
    tools.push(MItem::new(&t("计算大小"), Act::ComputeSize).at(Some(path.clone())));
    // 递归搜索的结果散落在各层子目录，需要能跳回它所在的文件夹。
    if state::in_search() {
        if let Some(parent) = path.parent() {
            tools.insert(
                0,
                MItem::new(&t("打开文件位置"), Act::Go).at(Some(parent.to_path_buf())),
            );
        }
    }
    vec![top, edit, tools]
}

/// 列表空白处右键：作用于当前目录。
pub fn blank_menu() -> Vec<Vec<MItem>> {
    let modes = [
        ViewMode::Details,
        ViewMode::LargeIcons,
        ViewMode::MediumIcons,
        ViewMode::List,
    ];
    let cur = state::current_path();
    let in_trash = cur.to_string_lossy() == crate::fs::places::TRASH_VIRTUAL;
    let mut view: Vec<MItem> = modes
        .iter()
        .map(|m| MItem::new(&t(m.label()), Act::View(*m)).check(state::view_mode() == *m))
        .collect();
    view.push(MItem::new(&t("显示隐藏的项目"), Act::ToggleHidden).check(state::hidden_shown()));
    let mut sections = vec![
        vec![
            MItem::new(&t("新建文件夹"), Act::NewFolder)
                .hint("Ctrl+Shift+N")
                .if_enabled(!in_trash),
            MItem::new(&t("新建文本文档"), Act::NewFile).if_enabled(!in_trash),
        ],
        vec![
            MItem::new(&t("清空回收站"), Act::EmptyTrash).if_enabled(in_trash),
            MItem::new(&t("粘贴"), Act::Paste)
                .if_enabled(!in_trash && state::has_clipboard())
                .hint("Ctrl+V"),
            MItem::new(&t("刷新"), Act::Refresh).hint("F5"),
            MItem::new(&t("撤销"), Act::Undo)
                .if_enabled(!in_trash && state::can_undo())
                .hint("Ctrl+Z"),
            MItem::new(&t("重做"), Act::Redo)
                .if_enabled(!in_trash && state::can_redo())
                .hint("Ctrl+Y"),
        ],
        vec![
            MItem::new(&t("全选"), Act::SelectAll).hint("Ctrl+A"),
            MItem::new(&t("反选"), Act::Invert).hint("Ctrl+I"),
        ],
        vec![
            MItem::new(&t("在文件资源管理器中显示"), Act::Reveal).at(Some(cur.clone())),
            MItem::new(&t("在终端中打开"), Act::OpenTerminal),
        ],
        vec![MItem::new(&t("属性"), Act::Props)],
    ];
    let recent: Vec<MItem> = state::recent_paths()
        .into_iter()
        .filter(|p| p != &cur && p.exists())
        .map(|p| {
            let label = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned());
            MItem::new(&label, Act::Go).at(Some(p))
        })
        .collect();
    if !recent.is_empty() {
        sections.push(vec![MItem::new(&t("最近访问"), Act::Go).submenu(vec![recent])]);
    }
    sections.push(view);
    sections
}

/// 工具栏「新建」下拉。
pub fn new_menu() -> Vec<Vec<MItem>> {
    let dir_ok = !state::is_virtual(&state::current_path());
    vec![vec![
        MItem::new(&t("文件夹"), Act::NewFolder).if_enabled(dir_ok),
        MItem::new(&t("文本文档"), Act::NewFile).if_enabled(dir_ok),
    ]]
}

/// 工具栏「排序方式」下拉。
pub fn sort_menu() -> Vec<Vec<MItem>> {
    let s = state::sort_spec();
    let mut items = vec![
        sort_item(&t("名称"), SortKey::Name, s.key, s.asc),
        sort_item(&t("修改日期"), SortKey::Modified, s.key, s.asc),
        sort_item(&t("类型"), SortKey::Type, s.key, s.asc),
        sort_item(&t("权限"), SortKey::Permissions, s.key, s.asc),
        sort_item(&t("所有者"), SortKey::Owner, s.key, s.asc),
        sort_item(&t("大小"), SortKey::Size, s.key, s.asc),
    ];
    items.extend(vec![
        MItem::new(&t("递增"), Act::Sort(SortAct::Asc(true))).check(s.asc),
        MItem::new(&t("递减"), Act::Sort(SortAct::Asc(false))).check(!s.asc),
        MItem::new(&t("文件夹置顶"), Act::Sort(SortAct::FoldersFirst(true))).check(s.folders_first),
    ]);
    vec![items]
}

fn sort_item(label: &str, k: SortKey, cur: SortKey, asc: bool) -> MItem {
    let checked = k == cur;
    let suffix = if checked {
        if asc { " ↑" } else { " ↓" }
    } else {
        ""
    };
    MItem::new(&format!("{label}{suffix}"), Act::Sort(SortAct::Key(k))).check(checked)
}

/// 工具栏「查看」下拉。
pub fn view_menu() -> Vec<Vec<MItem>> {
    let m = state::view_mode();
    vec![
        [
            ViewMode::Details,
            ViewMode::LargeIcons,
            ViewMode::MediumIcons,
            ViewMode::List,
        ]
        .iter()
        .map(|v| MItem::new(&t(v.label()), Act::View(*v)).check(m == *v))
        .collect(),
        vec![
            MItem::new(&t("显示隐藏的项目"), Act::ToggleHidden).check(state::hidden_shown()),
            MItem::new(&t("预览窗格"), Act::TogglePreview)
                .check(state::preview_open())
                .hint("Ctrl+P"),
            MItem::new(&t("深色主题"), Act::ToggleDark).check(state::is_dark()),
        ],
    ]
}

/// 工具栏「筛选器」下拉。
pub fn filter_menu() -> Vec<Vec<MItem>> {
    let cur = state::category();
    [
        Category::All,
        Category::Folder,
        Category::Document,
        Category::Image,
        Category::Music,
        Category::Video,
        Category::Archive,
        Category::Exec,
    ]
    .iter()
    .map(|c| MItem::new(&t(c.label()), Act::Category(*c)).check(*c == cur))
    .collect::<Vec<_>>()
    .chunks(4)
    .map(|s| s.to_vec())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_action_states() {
        let _ = LAST_CLICK.take();
        // 首次点击未选中项 → 选中
        assert_eq!(classify_click(3, false), ClickAction::Select);
        // 从「未选中 → 选中」的快双击第二下 → 打开
        assert_eq!(classify_click(3, true), ClickAction::Open);
        // 已选中项，隔很久再点 → 改名
        LAST_CLICK.set(Some((
            3,
            Instant::now() - Duration::from_millis(6000),
            true,
        )));
        assert_eq!(classify_click(3, true), ClickAction::Rename);
        // 已选中项，双击窗口内的第二下仍是打开（改名任务会被取消）
        LAST_CLICK.set(Some((3, Instant::now(), true)));
        assert_eq!(classify_click(3, true), ClickAction::Open);
        // 未选中项无论上次点击多久 → 仅选中
        LAST_CLICK.set(Some((
            3,
            Instant::now() - Duration::from_millis(600),
            false,
        )));
        assert_eq!(classify_click(3, false), ClickAction::Select);
        // 点另一个未选中行 → 选中
        assert_eq!(classify_click(4, false), ClickAction::Select);
        // 点另一个已选中行 → 改名
        assert_eq!(classify_click(5, true), ClickAction::Rename);
    }

    #[test]
    fn grid_cell_draws_filename() {
        use compose::foundation::Constraints;
        use compose::layout::{DrawCmd, create_root_node, draw_tree, perform_layout};
        use compose::material::{ColorScheme, MaterialTheme};
        use compose::runtime::{Composition, Recomposer, advance_frame};

        state::with_model(|m| {
            let t = m.tab_mut();
            t.entries = vec![FsEntry {
                name: "Report.DOC".into(),
                path: PathBuf::from("/tmp/Report.DOC"),
                is_dir: false,
                is_link: false,
                hidden: false,
                size: 1024,
                mtime_ms: 0,
                created_ms: 0,
                owner: "u".into(),
                permissions: "-rw-r--r--".into(),
                ext: "doc".into(),
                virtual_item: false,
                virtual_type: None,
                size_known: true,
                glyph: None,
            }];
            t.view = vec![0];
            t.view_mode = ViewMode::LargeIcons;
            t.renaming = None;
        });

        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(move || {
            MaterialTheme(ColorScheme::light(), move || {
                grid_cell(0, ViewMode::LargeIcons)
            });
        });
        perform_layout(root.clone(), Constraints::tight(116.0, 108.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(116.0, 108.0));

        let cmds = draw_tree(root);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, DrawCmd::Text { text, .. } if text == "Report.DOC")),
            "网格单元格应绘制文件名，实际命令：{cmds:?}"
        );
    }
}
