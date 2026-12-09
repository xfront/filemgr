//! 文件列表：详细信息 / 图标网格 / 列表三种虚拟化视图。
//!
//! 一行一个 Canvas 节点：图标、类型徽标、四列文本都在一次绘制里完成，
//! 组合成本与可见行数成正比（十万条目录也只组合屏幕内的几十行）。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use compose::async_rt::{sleep, spawn};
use compose::layout::{
    Alignment, Arrangement, Column, CrossAxisAlignment, DrawBuilder, Modifier, NodeRef, Policy,
    add_node, invalidate_draw_node, last_click_local, node_abs_rect, scroll_by, scroll_metrics,
    with_content_scope,
};
use compose::material::{glass_spec, liquid_glass_enabled, theme_colors};
use compose::prelude::Color;
use compose::raw_input::RawEvent;
use compose::runtime::{add_frame_driver, mutable_state_of, remember};
use compose::material::widgets::{
    BareTextField, BareTextFieldMultiline, GlassOrBg, Image, ImageSource, LazyColumn, LazyGrid,
    set_field_accent_selection, set_on_submit,
};

use super::{ctl, icons, input, menu, shell, theme};
use crate::fs::entry::{Category, FsEntry, Glyph, SortKey};
use crate::fs::format;
use crate::fs::open_with;
use crate::i18n::t;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, ClipKind, MainLazy, ViewMode};

/// 点击判定：上一次点击的行、时刻，以及那次点击**之前**该行是否已选中。
static LAST_CLICK: MainLazy<Cell<Option<(usize, Instant, bool)>>> = MainLazy::new(|| Cell::new(None));
/// 待执行改名的令牌：新点击会让旧任务失效，用于在双击窗口内区分打开与改名。
static RENAME_TOKEN: MainLazy<Cell<u64>> = MainLazy::new(|| Cell::new(0));
/// 橡皮筋起点（窗口逻辑坐标），按下即记，超过阈值才真的开始框选。
static ANCHOR: MainLazy<Cell<Option<(f32, f32)>>> = MainLazy::new(|| Cell::new(None));
/// 进行中的橡皮筋矩形；非空时行区会画出蓝色半透明框。
static BAND: MainLazy<Cell<Option<(f32, f32, f32, f32)>>> = MainLazy::new(|| Cell::new(None));
/// 刚结束一次框选：紧随其后的点击回调要跳过，否则选区会被压回单个条目。
static SUPPRESS: MainLazy<Cell<bool>> = MainLazy::new(|| Cell::new(false));
/// 上一次已「滚进视口」的焦点行；只有焦点真的变了才自动滚动，
/// 否则每帧都强行把焦点行拉回视口会和鼠标滚轮抢滚动，列表卡在选中行。
static LAST_FOCUS: MainLazy<Cell<Option<usize>>> = MainLazy::new(|| Cell::new(None));

/// 当前视图实际的滚动容器：视图切换后由 `body()` 每次重组时写入。
///
/// 不用框架的 `current_list()`：它从全部节点里挑最后一个注册句柄，视图切换时旧视图的帧驱动
/// 可能仍在注册，列数会沿用旧值（详情 1 → 网格 8），于是所有格子都被算成第一列。
static CURRENT_LIST: MainLazy<RefCell<Option<ListHandle>>> = MainLazy::new(|| RefCell::new(None));

/// 列表命中句柄：只依赖本模块刚创建的滚动节点与当前视图的行高/列数。
#[derive(Clone)]
struct ListHandle {
    node: NodeRef,
    extent: f32,
    columns: usize,
}

impl ListHandle {
    fn rect(&self) -> (f32, f32, f32, f32) {
        node_abs_rect(self.node.clone())
    }

    fn metrics(&self) -> Option<(f32, f32, f32)> {
        scroll_metrics(self.node.clone())
    }

    fn invalidate(&self) {
        invalidate_draw_node(self.node.clone());
    }

    /// 与矩形相交的可见条目索引（行主序，网格按当前列数换算）。
    fn items_in_rect(&self, rect: (f32, f32, f32, f32), count: usize) -> Vec<usize> {
        let Some((off, _, _)) = self.metrics() else {
            return Vec::new();
        };
        let (ax, ay, aw, lh) = self.rect();
        rect_items(rect, count, (ax, ay, aw, lh), off, self.extent, self.columns)
    }

    fn scroll_index_into_view(&self, index: usize) -> bool {
        let Some((off, content, view)) = self.metrics() else {
            return false;
        };
        if view <= 0.0 || content <= 0.0 {
            return false;
        }
        let cols = self.columns.max(1);
        let top = (index / cols) as f32 * self.extent;
        let h = self.extent;
        if top < off {
            scroll_by(self.node.clone(), top - off - h * 0.5);
            true
        } else if top + h > off + view {
            scroll_by(self.node.clone(), top + h - off - view + h * 0.5);
            true
        } else {
            false
        }
    }
}

fn current_list() -> Option<ListHandle> {
    CURRENT_LIST.with(|h| h.borrow().clone())
}

/// 最近一次有效的列表宽度。重组瞬间节点矩形可能还没刷新，这时必须沿用上一帧的值：
/// `grid_cols` 的视口估算按 splitter 的初始比例算，用户拖过分隔条后与实际宽度不符，
/// 于是同一块区域会在「实际宽度算出的列数」和「估算列数」之间来回跳。
static LAST_PANE_WIDTH: MainLazy<Cell<f32>> = MainLazy::new(|| Cell::new(0.0));

/// 当前列表区域的实际宽度。splitter 拖动后由上一帧布局给出。
/// 首帧尚未布局时宽度为 0，或视图切换瞬间句柄还是旧的窄节点，都会让网格列数算成 1；
/// 列表区不可能窄于视口的 30%，不满足就当作无值交给视口估算。
pub fn pane_width() -> Option<f32> {
    let (vw, _) = compose::layout::viewport_size();
    let live = current_list()
        .map(|h| h.rect().2)
        .filter(|w| *w >= 100.0 && *w >= vw * 0.30);
    if let Some(w) = live {
        LAST_PANE_WIDTH.set(w);
        return Some(w);
    }
    // 节点矩形暂不可用：用上一帧真实宽度，而不是按初始比例重估。
    let cached = LAST_PANE_WIDTH.get();
    (cached >= 100.0).then_some(cached)
}

/// 纯几何命中：把点所在矩形换成条目索引。列数必须来自当前视图，旧视图的列数会把
/// 所有网格格子算成第一列。
fn rect_items(
    rect: (f32, f32, f32, f32),
    count: usize,
    bounds: (f32, f32, f32, f32),
    off: f32,
    extent: f32,
    columns: usize,
) -> Vec<usize> {
    let (ax, ay, aw, lh) = bounds;
    let cols = columns.max(1);
    let cw = aw / cols as f32;
    let ch = extent.max(1.0);
    let rows = count.div_ceil(cols);
    let hit = |x0: f32, y0: f32, x1: f32, y1: f32| {
        rect.0 < x1 && x0 < rect.2 && rect.1 < y1 && y0 < rect.3
    };
    let first = (off / ch).floor().max(0.0) as usize;
    let last = ((off + lh) / ch).ceil() as usize + 1;
    let mut out = Vec::new();
    for r in first..rows.min(last) {
        for c in 0..cols {
            let i = r * cols + c;
            if i >= count {
                break;
            }
            let x0 = ax + c as f32 * cw;
            let y0 = ay + r as f32 * ch - off;
            if hit(x0, y0, x0 + cw, y0 + ch) {
                out.push(i);
            }
        }
    }
    out
}

/// 条目拖放会话：按下时固化路径与修饰键，移动超过阈值才真正成为拖拽。
#[derive(Clone)]
struct ItemDrag {
    start: (f32, f32),
    last: (f32, f32),
    paths: Rc<Vec<PathBuf>>,
    kind: ClipKind,
    glyph: Glyph,
    active: bool,
}
static ITEM_DRAG: MainLazy<RefCell<Option<ItemDrag>>> = MainLazy::new(|| RefCell::new(None));
/// 当前高亮的放置目标文件夹；绘制时直接读，避免每次移动都重组整棵树。
static DROP_TARGET: MainLazy<RefCell<Option<PathBuf>>> = MainLazy::new(|| RefCell::new(None));
/// 提示框自己的节点：只失效它才能刷新绘制缓存，失效父节点不会带着兄弟节点重画。
static DRAG_OVERLAY: MainLazy<RefCell<Option<NodeRef>>> = MainLazy::new(|| RefCell::new(None));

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
        (t("名称"), SortCol::Name),
        (t("修改日期"), SortCol::Date),
        (t("类型"), SortCol::Type),
        (t("权限"), SortCol::Permissions),
        (t("所有者"), SortCol::Owner),
        (t("大小"), SortCol::Size),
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
    let hint_bg = colors.primary;
    let hint_edge = colors.on_surface.with_alpha(0.5);
    let hint_st = theme::body(colors.on_primary);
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
                colors.surface,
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
        // 提示框必须最后添加：父节点的 draw 在子节点之前执行，画在父节点上会被行/格子盖住。
        let hint_st = hint_st.clone();
        let ghost_colors = colors.clone();
        let overlay = add_node(Policy::Leaf, Modifier::new().fill_max_size().no_hit());
        DRAG_OVERLAY.with(|o| *o.borrow_mut() = Some(overlay.clone()));
        overlay.borrow_mut().draw = Some(Box::new(
            move |b: &mut DrawBuilder, x, y, w, h| {
                    let Some(hint) = drag_hint_text() else {
                        return;
                    };
                    let tw = measure(&hint, &hint_st);
                    let bw = tw + 20.0;
                    let bh = 26.0;
                    let ((px, py), glyph) = ITEM_DRAG
                        .with(|d| {
                            d.borrow()
                                .as_ref()
                                .map(|drag| (drag.last, drag.glyph))
                        })
                        .unwrap_or(((x + 12.0, y + 12.0), Glyph::Folder));
                    // 拖动残影：按大图标视图的尺寸绘制，跟 Mint/Nemo 的拖影一样大。
                    let ghost_s = 72.0;
                    icons::draw(
                        b,
                        px - ghost_s * 0.5,
                        py - ghost_s * 0.5,
                        ghost_s,
                        ghost_s,
                        glyph,
                        ghost_colors,
                    );
                    let mut bx = px + ghost_s * 0.5 + 8.0;
                    let mut by = py + 12.0;
                    if bx + bw > x + w - 6.0 {
                        bx = px - ghost_s * 0.5 - bw - 8.0;
                    }
                    if by + bh > y + h - 6.0 {
                        by = py - bh - 14.0;
                    }
                    bx = bx.max(x + 6.0);
                    by = by.max(y + 6.0);
                    b.fill_rrect(bx, by, bw, bh, 4.0, hint_bg);
                    b.stroke_rrect(bx, by, bw, bh, 4.0, hint_edge, 1.0);
                    b.draw_text(bx + 10.0, by + 5.0, &hint, &hint_st, tw);
            },
        ));
    });
    // 橡皮筋画在列表容器上：一个矩形，比每行各画一段的边框干净。
    let band_host = id.clone();
    {
        let mut n = band_host.borrow_mut();
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            if let Some((x0, y0, x1, y1)) = BAND.get() {
                let (l, t) = (x0.max(x), y0.max(y));
                let (r, bo) = (x1.min(x + w), y1.min(y + h));
                if r > l && bo > t {
                    b.fill_rect(l, t, r - l, bo - t, band_fill);
                    b.stroke_rrect(l, t, r - l, bo - t, 0.0, band_edge, 1.0);
                }
            }
        }));
        n.on_click = Some(Box::new(move || {
            // 空白处单击：改名中先取消改名；框选收尾的那一下由 SUPPRESS 挡掉。
            if take_suppress() {
                return;
            }
            if state::rename_row().is_some() {
                dispatch(Intent::CancelRename);
                return;
            }
            dispatch(Intent::ClearSelection);
        }));
        n.on_secondary_click = Some(Box::new(move || {
            // 空白处右键作用于当前目录，先清掉旧选区/改名再弹菜单。
            if state::rename_row().is_some() {
                dispatch(Intent::CancelRename);
            } else {
                dispatch(Intent::ClearSelection);
            }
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
        sort.key == SortKey::Name,
        sort.key == SortKey::Modified,
        sort.key == SortKey::Type,
        sort.key == SortKey::Permissions,
        sort.key == SortKey::Owner,
        sort.key == SortKey::Size,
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
                SortCol::Name => SortKey::Name,
                SortCol::Date => SortKey::Modified,
                SortCol::Type => SortKey::Type,
                SortCol::Permissions => SortKey::Permissions,
                SortCol::Owner => SortKey::Owner,
                SortCol::Size => SortKey::Size,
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
    let dummy = remember(|| mutable_state_of(usize::MAX));
    let count = state::row_count();
    let modifier = Modifier::new().fill_max_width().weight(1.0, true);
    {
        let handle = match mode {
            ViewMode::Details | ViewMode::List => {
                let node = LazyColumn(modifier, count, dummy, theme::ROW_H, move |k| {
                    row(k, mode, theme::ROW_H)
                });
                ListHandle { node, extent: theme::ROW_H, columns: 1 }
            }
            ViewMode::LargeIcons | ViewMode::MediumIcons => {
                let (cw, ch) = mode.cell();
                let cols = grid_cols(cw).max(1);
                let node = LazyGrid(modifier, count, cols, dummy, (cw, ch), move |k| {
                    grid_cell(k, mode)
                });
                ListHandle { node, extent: ch, columns: cols }
            }
        };
        CURRENT_LIST.with(|h| *h.borrow_mut() = Some(handle));
    }
    remember(|| add_frame_driver(keep_focus_visible));
    if count == 0 {
        empty_state();
    }
}

/// 网格一行几列：优先用 splitter 分配后的列表实际宽度，首次组合再按初始比例估算。
pub fn grid_cols(cell_w: f32) -> usize {
    let avail = pane_width().unwrap_or_else(|| {
        let (vw, _) = compose::layout::viewport_size();
        let ratio = if state::preview_open() { 0.58 } else { 0.83 };
        // 首帧视口可能还是 0；给一个保守下限，至少不会退化成 1 列。
        (vw * ratio - 44.0).max(420.0)
    });
    cols_from_width(avail, cell_w)
}

fn cols_from_width(avail: f32, cell_w: f32) -> usize {
    if cell_w <= 0.0 {
        return 1;
    }
    ((avail / cell_w).floor() as usize).max(1)
}

/// 条目能否作为拖放源。虚拟项（此电脑的卷条目）与失效路径虽然可点击，却不参与拖放；
/// 按下时也不能按「空白」设 ANCHOR，否则 Release 会写 SUPPRESS 把真正的打开点击吞掉。
fn draggable_entry(entry: &FsEntry) -> bool {
    !entry.virtual_item && entry.path.exists()
}

/// 文件列表的原始鼠标入口：先看是不是条目拖放，否则退回橡皮筋框选。
///
/// 引擎的点击模型不带修饰键也不区分「按下后拖动」，所以这两种手势都在 raw 层自己做。
/// 返回 `true` 表示事件已被消费；Release 一律放行，让引擎收尾按压状态。
pub fn marquee_mouse(ev: &RawEvent, win_w: f32) -> bool {
    let Some(lazy) = current_list() else {
        return false;
    };
    let (vw, _) = compose::layout::viewport_size();
    let scale = if vw > 0.0 { win_w / vw } else { 1.0 };
    match ev {
        RawEvent::Press { x, y, button } => {
            // 右键/模态下的 Press 不能吃掉上一次框选的 SUPPRESS，否则引擎补发的 click 会清掉选区。
            if *button != 0 || blocked() {
                return false;
            }
            SUPPRESS.set(false);
            ANCHOR.set(None);
            // 上一次拖拽若没收到 Release（鼠标被别的应用抢走），残留的高亮会挡住下一次点击。
            if BAND.take().is_some() {
                lazy.invalidate();
            }
            if ITEM_DRAG.with(|d| d.borrow_mut().take()).is_some() {
                set_drop_target(None, &lazy);
            }
            let (lx, ly) = (*x / scale, *y / scale);
            let (ax, ay, aw, ah) = lazy.rect();
            // 右缘 14px 是 compose 内置滚动条，手势都不抢它的位置。
            if lx < ax || lx > ax + aw - 14.0 || ly < ay || ly > ay + ah {
                return false;
            }
            let Some(row) = row_at(&lazy, lx, ly) else {
                ANCHOR.set(Some((lx, ly)));
                return false;
            };
            let Some(entry) = state::row_entry(row) else {
                ANCHOR.set(Some((lx, ly)));
                return false;
            };
            // 网格格子按整格命中，视觉上的空白也落在某个条目上；
            // 只有点在图标/文件名上才进入条目拖放，否则作为框选起点。
            if !grid_content_hit(&lazy, lx, ly, row, &entry, state::rename_path().is_some()) {
                ANCHOR.set(Some((lx, ly)));
                return false;
            }
            let dragged_path = entry.path.clone();
            let glyph = icons::glyph_for(&entry);
            if !draggable_entry(&entry) {
                return false;
            }
            let paths = if state::row_is_selected(row) {
                state::selected_paths()
            } else {
                vec![dragged_path]
            };
            if paths.is_empty() {
                ANCHOR.set(Some((lx, ly)));
                return false;
            }
            let (ctrl, _, _) = input::mods();
            ITEM_DRAG.with(|d| {
                *d.borrow_mut() = Some(ItemDrag {
                    start: (lx, ly),
                    last: (lx, ly),
                    paths: Rc::new(paths),
                    kind: if ctrl { ClipKind::Copy } else { ClipKind::Cut },
                    glyph,
                    active: false,
                });
            });
            false
        }
        RawEvent::Move { x, y } => {
            let Some(mut drag) = ITEM_DRAG.with(|d| d.borrow().clone()) else {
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
                return true;
            };
            let (lx, ly) = (*x / scale, *y / scale);
            drag.last = (lx, ly);
            // Press 时的全局修饰键可能比 ModifiersChanged 慢一帧，拖动过程中持续重读，
            // 避免刚按下 Ctrl 就拖时把「复制」误判成破坏性的「移动」。
            let (ctrl, _, _) = input::mods();
            drag.kind = if ctrl { ClipKind::Copy } else { ClipKind::Cut };
            if !drag.active && (lx - drag.start.0).abs().max((ly - drag.start.1).abs()) < 8.0 {
                ITEM_DRAG.with(|d| *d.borrow_mut() = Some(drag));
                return false;
            }
            drag.active = true;
            let target = drop_target_at(&lazy, lx, ly, drag.paths.as_slice());
            ITEM_DRAG.with(|d| *d.borrow_mut() = Some(drag));
            set_drop_target(target, &lazy);
            true
        }
        RawEvent::Release { button, .. } => {
            let drag = ITEM_DRAG.with(|d| d.borrow_mut().take());
            set_drop_target(None, &lazy);
            if let Some(drag) = drag {
                if drag.active {
                    SUPPRESS.set(true);
                    // 松手前最后再确认一次 Ctrl：拖动途中按下也应作为复制。
                    let (ctrl, _, _) = input::mods();
                    let kind = if ctrl { ClipKind::Copy } else { drag.kind };
                    // 松手坐标不可靠，落点用最后一次 Move 记录的位置。
                    if let Some(dest) =
                        drop_target_at(&lazy, drag.last.0, drag.last.1, drag.paths.as_slice())
                    {
                        dispatch(Intent::DropItems {
                            kind,
                            items: (*drag.paths).clone(),
                            dest,
                        });
                    }
                    lazy.invalidate();
                }
                return false;
            }
            // 空白按下但没拖动：在这里收口，别让引擎把 click 派给格子选中该项。
            let blank_click = ANCHOR.get().is_some() && BAND.get().is_none();
            ANCHOR.set(None);
            if *button != 0 || BAND.get().is_none() {
                if blank_click && *button == 0 {
                    SUPPRESS.set(true);
                    if state::rename_path().is_some() {
                        dispatch(Intent::CancelRename);
                    } else {
                        dispatch(Intent::ClearSelection);
                    }
                    lazy.invalidate();
                }
                return false;
            }
            // 松手事件不带可靠坐标，选区以最后一次 Move 为准。
            BAND.set(None);
            SUPPRESS.set(true);
            lazy.invalidate();
            false
        }
        _ => false,
    }
}

/// 点所在的行索引。零面积点不会被 `items_in_rect` 命中，给一个极小正矩形。
fn row_at(lazy: &ListHandle, lx: f32, ly: f32) -> Option<usize> {
    lazy.items_in_rect((lx, ly, lx + 0.5, ly + 0.5), state::row_count())
        .into_iter()
        .next()
}

/// 网格视图里点击是否落在条目的可见内容（图标或文件名）上。
///
/// `LazyGrid` 按整格宽/整格高命中，格子四周与图标之间的空白几何上仍属于该条目。
/// 这些空白要留给橡皮筋框选，否则一按下就进入条目拖放，永远拉不出选区。
fn grid_content_hit(
    lazy: &ListHandle,
    lx: f32,
    ly: f32,
    row: usize,
    e: &FsEntry,
    renaming: bool,
) -> bool {
    let mode = state::view_mode();
    if !matches!(mode, ViewMode::LargeIcons | ViewMode::MediumIcons) {
        return true;
    }
    let Some((off, _, _)) = lazy.metrics() else {
        return true;
    };
    let (ax, ay, aw, _) = lazy.rect();
    let cols = grid_cols(mode.cell().0).max(1);
    let cw = aw / cols as f32;
    let ch = mode.cell().1;
    let cell_x = ax + (row % cols) as f32 * cw;
    let cell_y = ay + (row / cols) as f32 * ch - off;
    let thumb = mode == ViewMode::LargeIcons && !e.is_dir
        && icons::glyph_for(e) == Glyph::Picture;
    if grid_content_hit_at(mode, cw, cell_x, cell_y, lx, ly, thumb) {
        return true;
    }
    // 改名框比名字矩形更高；点它的下半部分仍是编辑，不能当成空白取消改名。
    if renaming {
        return grid_rename_box_hit(mode, cw, cell_x, cell_y, lx, ly);
    }
    false
}

/// 改名框命中：与 `grid_rename_box` 共用同一组几何。
fn grid_rename_box_hit(
    mode: ViewMode,
    cw: f32,
    cell_x: f32,
    cell_y: f32,
    lx: f32,
    ly: f32,
) -> bool {
    let (top, h) = grid_rename_box(mode);
    (cell_x..=cell_x + cw).contains(&lx) && (cell_y + top..=cell_y + top + h).contains(&ly)
}

/// 纯几何判定：点在单元格的图标矩形或文件名矩形内才算命中条目。
fn grid_content_hit_at(
    mode: ViewMode,
    cw: f32,
    cell_x: f32,
    cell_y: f32,
    lx: f32,
    ly: f32,
    thumb: bool,
) -> bool {
    let area = grid_icon_side(mode, thumb);
    let icon_x = cell_x + (cw - area) * 0.5;
    let icon_y = cell_y + grid_icon_top(mode);
    let name_y = cell_y + grid_name_top(mode);
    let pad = theme::VIEW_PAD_X;
    let on_icon = (icon_x..=icon_x + area).contains(&lx)
        && (icon_y..=icon_y + area).contains(&ly);
    let on_name = (cell_x + pad..=cell_x + cw - pad).contains(&lx)
        && (name_y - 2.0..=name_y + 22.0).contains(&ly);
    on_icon || on_name
}

/// 松手落点是否是合法的目标文件夹：不能落回源项自身或源目录内部。
fn drop_target_at(lazy: &ListHandle, lx: f32, ly: f32, sources: &[PathBuf]) -> Option<PathBuf> {
    let (ax, ay, aw, ah) = lazy.rect();
    let target = if lx < ax || lx > ax + aw - 14.0 || ly < ay || ly > ay + ah {
        // 列表之外先看左侧导航树里的目录行。
        shell::sidebar_drop_target_at(lx, ly)?
    } else {
        let i = row_at(lazy, lx, ly)?;
        let e = state::row_entry(i)?;
        if !e.is_dir || e.virtual_item || !e.path.is_dir() {
            return None;
        }
        e.path.clone()
    };
    if sources.iter().any(|s| target == *s || target.starts_with(s)) {
        return None;
    }
    Some(target)
}

fn invalidate_drag_overlay() {
    if let Some(id) = DRAG_OVERLAY.with(|o| o.borrow().clone()) {
        compose::layout::invalidate_draw_node(id);
    }
}

fn set_drop_target(target: Option<PathBuf>, lazy: &ListHandle) {
    let changed = DROP_TARGET.with(|t| {
        let mut t = t.borrow_mut();
        if *t != target {
            *t = target;
            true
        } else {
            false
        }
    });
    if changed {
        lazy.invalidate();
        shell::invalidate_tree_rows();
    }
    invalidate_drag_overlay();
}

pub(crate) fn drop_target_is(path: &Path) -> bool {
    DROP_TARGET.with(|t| t.borrow().as_deref() == Some(path))
}

/// 拖动中跟随光标的提示：`移动/复制 N 项 [到 目标文件夹]`。
fn drag_hint_text() -> Option<String> {
    let drag = ITEM_DRAG.with(|d| d.borrow().clone())?;
    if !drag.active {
        return None;
    }
    let count = drag.paths.len().to_string();
    let target = DROP_TARGET.with(|t| t.borrow().clone());
    let text = match (drag.kind, target) {
        (ClipKind::Copy, Some(path)) => t("复制 %s 项到 “%s”")
            .replacen("%s", &count, 1)
            .replacen("%s", &path_label(&path), 1),
        (ClipKind::Cut, Some(path)) => t("移动 %s 项到 “%s”")
            .replacen("%s", &count, 1)
            .replacen("%s", &path_label(&path), 1),
        (ClipKind::Copy, None) => t("复制 %s 项").replacen("%s", &count, 1),
        (ClipKind::Cut, None) => t("移动 %s 项").replacen("%s", &count, 1),
    };
    Some(text)
}

fn path_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// 模态/菜单/地址栏编辑让位；改名态例外，空白单击要能在 raw 层取消改名。
fn blocked() -> bool {
    state::modal_open() || menu::is_open() || state::address_edit()
}

/// 框选收尾的那一下点击只用来吞事件：否则引擎会把选区压回落点上的单个条目。
fn take_suppress() -> bool {
    SUPPRESS.replace(false)
}

/// 命中矩形的条目路径。索引命中由本模块的 `ListHandle` 按当前视图统一计算，
/// 这里只把可见行索引映射回文件条目。
fn rows_in(rect: (f32, f32, f32, f32)) -> Vec<PathBuf> {
    let Some(lazy) = current_list() else {
        return Vec::new();
    };
    lazy.items_in_rect(rect, state::row_count())
        .into_iter()
        .filter_map(|i| state::row_entry(i).map(|e| e.path.clone()))
        .collect()
}

/// 详情行与网格格子共用的点击语义：选中 / 双击打开 / 延时改名。
fn handle_file_click(row: usize, path: PathBuf, is_dir: bool) {
    // 框选/空白单击的收尾点击先吞掉，改名态也不能抢在取消之前提交。
    if take_suppress() {
        return;
    }
    let (ctrl, shift, _) = input::mods();
    // 改名态下点任何项 = 提交并退出，不再叠加选中/打开/改名。
    if let Some(path) = state::rename_path() {
        let text = state::rename_text().read_clone();
        dispatch(Intent::CommitRename { path, name: text });
        let _ = LAST_CLICK.take();
        cancel_pending_rename();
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
    let renaming = state::rename_path().as_deref() == Some(e.path.as_path());
    let hovered = remember(|| mutable_state_of(false));
    let is_h = hovered.get();
    let bg = if sel {
        theme::selected(!renaming && !state::address_edit(), dark)
    } else if is_h {
        theme::hover(dark)
    } else if liquid_glass_enabled() {
        Color::TRANSPARENT
    } else {
        colors.surface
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
            rename_field(mode, e2.path.clone());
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
        let drop_path = path.clone();
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            if drop_target_is(&drop_path) && w > 4.0 && h > 4.0 {
                b.fill_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 4.0, colors.primary_container);
                b.stroke_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 4.0, colors.primary, 2.0);
            }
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
        ViewMode::LargeIcons if thumb => 76.0,
        ViewMode::LargeIcons => 72.0,
        ViewMode::MediumIcons => 48.0,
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
/// 大/中图标视图单元格已增高，名称基线随图标一起下移，仍留足底部空间。
fn grid_name_top(mode: ViewMode) -> f32 {
    match mode {
        ViewMode::LargeIcons => 84.0,
        ViewMode::MediumIcons => 58.0,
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
    let renaming = state::rename_path().as_deref() == Some(e.path.as_path());
    let cell_bg = if state::row_is_selected(idx) {
        theme::selected(!state::address_edit(), colors.is_dark())
    } else if liquid_glass_enabled() {
        // 网格格子的实色底会把下面 GlassOrBg 的毛玻璃整个盖住；
        // 玻璃模式下让普通格子透明，只保留选中态高亮。
        Color::TRANSPARENT
    } else {
        colors.surface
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
            let (ctrl, _, _) = input::mods();
            cancel_pending_rename();
            if !ctrl || !state::row_is_selected_path(&menu_path) {
                dispatch(Intent::SelectPath(menu_path.clone()));
            }
            menu::open_at_cursor(file_menu(&menu_path));
        }));
        let drop_path = path.clone();
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            if drop_target_is(&drop_path) && w > 4.0 && h > 4.0 {
                b.fill_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 4.0, colors.primary_container);
                b.stroke_rrect(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 4.0, colors.primary, 2.0);
            }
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
    // 缩略图和编辑框必须在同一个内容作用域里创建：两个作用域挂到同一节点时，
    // 后一个 run_scope 会清掉前一个作用域挂的孩子，导致缩略图消失。
    with_content_scope(node, move || {
        if thumb {
            let ts = area;
            let top = grid_icon_top(mode);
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
        }
        // 编辑框最后挂，绘制层级在缩略图之上；grab_field 按 text_value 找节点，不依赖顺序。
        if renaming {
            rename_field(mode, path.clone());
        }
    });
}

/// 改名框相对单元格的顶部与高度：绘制与命中共用同一套几何。
fn grid_rename_box(mode: ViewMode) -> (f32, f32) {
    match mode {
        ViewMode::LargeIcons => (80.0, 48.0),
        ViewMode::MediumIcons => (52.0, 44.0),
        _ => (0.0, 24.0),
    }
}

fn rename_field(mode: ViewMode, path: PathBuf) {
    let st = state::rename_text();
    let grid = !matches!(mode, ViewMode::Details | ViewMode::List);
    // 图标底边 = icon_top + icon_side；输入框从下一像素开始，避免底色压住图标/缩略图。
    let (field_top, field_h) = grid_rename_box(mode);
    let max_lines = match mode {
        ViewMode::LargeIcons => 3,
        ViewMode::MediumIcons => 2,
        _ => 1,
    };
    let node = if grid {
        add_node(
            Policy::Box(Alignment::TopCenter),
            Modifier::new()
                .fill_max_size()
                .height(field_h)
                .padding_ltrb(0.0, field_top, 0.0, 4.0),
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
        if grid {
            BareTextFieldMultiline(
                st.clone(),
                "",
                Modifier::new().fill_max_width().height(field_h),
                max_lines,
            );
        } else {
            BareTextField(st.clone(), "", Modifier::new().fill_max_width());
        }
        let target = path.clone();
        set_on_submit(st.clone(), move || {
            let text = state::rename_text().read_clone();
            dispatch(Intent::CommitRename {
                path: target.clone(),
                name: text,
            });
        });
    });
    // 焦点和全选都只做一次：后台扫描触发重组时不要再抢焦点/重选已输入内容。
    if state::take_field_focus(state::Field::Rename) {
        set_field_accent_selection(st.clone(), true);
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
    let Some(lazy) = current_list() else { return };
    let Some((_, content, view)) = lazy.metrics() else {
        return;
    };
    // 重组中途视口/内容高度还是 0，此时算滚动会把列表莫名其妙滚走；下一帧再试。
    if view <= 0.0 || content <= 0.0 {
        return;
    }
    // 视口就绪、本轮由我们接管：无论是否需要滚动都记账，之后滚轮就能自由滚动。
    LAST_FOCUS.set(Some(row));
    // 鼠标点选的行本来就在视口里，别把它往上拽；只有键盘导航才主动滚进视口。
    if state::focus_scroll() {
        lazy.scroll_index_into_view(row);
    }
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
        MItem::new(&t("复制文件路径"), Act::CopyPath).at(Some(path.clone())),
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
    fn pane_width_reuses_last_valid_width_when_rect_unavailable() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        CURRENT_LIST.with(|h| *h.borrow_mut() = None);
        LAST_PANE_WIDTH.set(0.0);
        // 从未拿到过有效宽度时仍返回 None，交给视口估算兜首帧。
        assert_eq!(pane_width(), None);

        // 记下拖过 splitter 后的真实宽度；矩形暂时不可用时必须沿用它，
        // 否则 grid_cols 会退回初始比例估算，列数在 10/11 之间跳。
        LAST_PANE_WIDTH.set(1000.0);
        assert_eq!(pane_width(), Some(1000.0));
        assert_eq!(grid_cols(96.0), cols_from_width(1000.0, 96.0));
        LAST_PANE_WIDTH.set(0.0);
    }

    #[test]
    fn grid_columns_from_width() {
        // 116px 单元格：常见列表宽度约 800px 应得 6 列，不能因首帧窄宽度退化成 1 列。
        assert_eq!(cols_from_width(800.0, 116.0), 6);
        assert_eq!(cols_from_width(420.0, 116.0), 3);
        assert_eq!(cols_from_width(100.0, 116.0), 1);
        assert_eq!(cols_from_width(800.0, 0.0), 1);
    }

    #[test]
    fn file_menu_copy_path_targets_clicked_item() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        state::with_model(|m| {
            m.tab_mut().selected.clear();
            m.tab_mut().search = None;
        });
        let path = PathBuf::from("/tmp/track.svg");
        let sections = file_menu(&path);
        let item = sections
            .iter()
            .flatten()
            .find(|i| i.act == Act::CopyPath)
            .expect("文件右键菜单应有复制文件路径");
        assert_eq!(
            item.path.as_deref(),
            Some(path.as_path()),
            "复制的应是右键点击的文件完整路径，而不是当前目录"
        );
    }

    #[test]
    fn rect_items_uses_current_grid_columns() {
        // 大图标：容器宽 1057、8 列、行高 132。第二格图标中心的点必须命中索引 1；
        // 若沿用详情视图的列数 1，这里会错误地命中第 0 项（曾经的“只能选中第一个”）。
        let bounds = (223.0, 134.0, 1057.0, 648.0);
        let point = (410.0, 167.0, 410.5, 167.5);
        assert_eq!(rect_items(point, 60, bounds, 0.0, 132.0, 8), vec![1]);
        // 第二行第三列对应索引 10。
        let lower = (544.0, 299.0, 544.5, 299.5);
        assert_eq!(rect_items(lower, 60, bounds, 0.0, 132.0, 8), vec![10]);
        // 详情视图仍是单列，行高 29：y=150 落在第 0 行。
        let detail_point = (410.0, 150.0, 410.5, 150.5);
        assert_eq!(rect_items(detail_point, 60, bounds, 0.0, 29.0, 1), vec![0]);
    }

    #[test]
    fn grid_content_hit_separates_blank_area() {
        // 大图标：图标中心、文件名命中，格子空白让给框选。
        assert!(grid_content_hit_at(
            ViewMode::LargeIcons, 120.0, 0.0, 0.0, 60.0, 38.0, false
        ));
        assert!(grid_content_hit_at(
            ViewMode::LargeIcons, 120.0, 0.0, 0.0, 60.0, 94.0, false
        ));
        // 图标左侧空白、图标与名字之间、名字下方都不命中条目。
        assert!(!grid_content_hit_at(
            ViewMode::LargeIcons, 120.0, 0.0, 0.0, 3.0, 40.0, false
        ));
        assert!(!grid_content_hit_at(
            ViewMode::LargeIcons, 120.0, 0.0, 0.0, 60.0, 78.0, false
        ));
        assert!(!grid_content_hit_at(
            ViewMode::LargeIcons, 120.0, 0.0, 0.0, 60.0, 120.0, false
        ));

        // 中图标：图标中心命中，底部空白不命中。
        assert!(grid_content_hit_at(
            ViewMode::MediumIcons, 100.0, 0.0, 0.0, 50.0, 24.0, false
        ));
        assert!(!grid_content_hit_at(
            ViewMode::MediumIcons, 100.0, 0.0, 0.0, 50.0, 100.0, false
        ));
    }

    #[test]
    fn virtual_volume_entry_is_not_drag_source() {
        // 此电脑的卷条目：virtual_item=true，但 is_dir=true 且路径是真实存在的挂载点。
        // 它必须是可点击条目，按下时又不能设框选锚点——否则 Release 写 SUPPRESS 会吞掉双击打开。
        let vol = FsEntry::virtual_dir("root", PathBuf::from("/"), "本地磁盘");
        assert!(vol.is_dir);
        assert!(vol.path.exists());
        assert!(!draggable_entry(&vol), "虚拟卷条目不可作为拖放/框选源");

        let missing = FsEntry::virtual_dir(
            "gone",
            PathBuf::from("/nonexistent/filemgr-drag-test"),
            "本地磁盘",
        );
        assert!(!draggable_entry(&missing), "失效路径不可作为拖放源");
    }

    #[test]
    fn grid_rename_box_hit_covers_full_field() {
        // 大图标改名框 y 80..128，比名字矩形高；框底仍是编辑，不该当空白取消。
        assert!(grid_rename_box_hit(
            ViewMode::LargeIcons, 120.0, 0.0, 0.0, 60.0, 90.0
        ));
        assert!(grid_rename_box_hit(
            ViewMode::LargeIcons, 120.0, 0.0, 0.0, 60.0, 120.0
        ));
        assert!(!grid_rename_box_hit(
            ViewMode::LargeIcons, 120.0, 0.0, 0.0, 60.0, 60.0
        ));
        // 中图标 y 52..96。
        assert!(grid_rename_box_hit(
            ViewMode::MediumIcons, 100.0, 0.0, 0.0, 50.0, 90.0
        ));
        assert!(!grid_rename_box_hit(
            ViewMode::MediumIcons, 100.0, 0.0, 0.0, 50.0, 100.0
        ));
    }

    #[test]
    fn click_action_states() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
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

        let _guard = state::UI_TEST_LOCK.lock().unwrap();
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
        perform_layout(root.clone(), Constraints::tight(116.0, 132.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(116.0, 132.0));

        let cmds = draw_tree(root);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, DrawCmd::Text { text, .. } if text == "Report.DOC")),
            "网格单元格应绘制文件名，实际命令：{cmds:?}"
        );
    }

    #[test]
    fn drag_hint_follows_kind_and_target() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        ITEM_DRAG.with(|d| {
            *d.borrow_mut() = Some(ItemDrag {
                start: (0.0, 0.0),
                last: (10.0, 10.0),
                paths: Rc::new(vec![
                    PathBuf::from("/tmp/a.txt"),
                    PathBuf::from("/tmp/b.txt"),
                ]),
                kind: ClipKind::Cut,
                glyph: Glyph::Folder,
                active: true,
            });
        });
        DROP_TARGET.with(|t| *t.borrow_mut() = Some(PathBuf::from("/tmp/dest")));
        let hint = drag_hint_text().unwrap();
        assert!(hint.contains('2'));
        assert!(hint.contains("dest"));

        DROP_TARGET.with(|t| *t.borrow_mut() = None);
        let hint = drag_hint_text().unwrap();
        assert!(hint.contains('2'));
        assert!(!hint.contains("dest"));

        ITEM_DRAG.with(|d| *d.borrow_mut() = None);
        assert!(drag_hint_text().is_none());
    }

    #[test]
    fn drag_overlay_draws_hint_after_manual_invalidation() {
        use compose::foundation::Constraints;
        use compose::layout::{DrawCmd, create_root_node, draw_tree, perform_layout};
        use compose::runtime::{Composition, Recomposer, advance_frame};

        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(|| list_area());
        perform_layout(root.clone(), Constraints::tight(300.0, 300.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(300.0, 300.0));

        assert!(DRAG_OVERLAY.with(|o| o.borrow().is_some()));
        ITEM_DRAG.with(|d| {
            *d.borrow_mut() = Some(ItemDrag {
                start: (0.0, 0.0),
                last: (40.0, 40.0),
                paths: Rc::new(vec![PathBuf::from("/tmp/a.txt")]),
                kind: ClipKind::Cut,
                glyph: Glyph::Folder,
                active: true,
            });
        });
        DROP_TARGET.with(|t| *t.borrow_mut() = None);
        invalidate_drag_overlay();

        let cmds = draw_tree(root.clone());
        let expected = drag_hint_text().unwrap();
        assert!(
            cmds.iter().any(|c| matches!(
                c,
                DrawCmd::Text { text, .. } if text.as_str() == expected
            )),
            "覆盖层应绘制提示文本，实际命令：{cmds:?}"
        );
        ITEM_DRAG.with(|d| *d.borrow_mut() = None);
    }
}
