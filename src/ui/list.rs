//! 文件列表：详细信息 / 图标网格 / 列表三种虚拟化视图。
//!
//! 一行一个 Canvas 节点：图标、类型徽标、四列文本都在一次绘制里完成，
//! 组合成本与可见行数成正比（十万条目录也只组合屏幕内的几十行）。

use std::cell::Cell;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use compose::layout::{
    Alignment, Arrangement, CrossAxisAlignment, DrawBuilder, Modifier, NodeId, Policy, add_node,
    invalidate_draw_node, last_click_local, node_abs_rect, scroll_by, scroll_metrics,
    with_content_scope,
};
use compose::material::theme_colors;
use compose::prelude::Color;
use compose::raw_input::RawEvent;
use compose::runtime::{add_frame_driver, mutableStateOf, remember, with_rt_pub};
use compose_material::widgets::{BareTextField, LazyColumn, set_on_submit};

use crate::fs::entry::{Category, FsEntry};
use crate::fs::format;
use crate::state::{self, ViewMode};
use super::{ctl, icons, input, menu, theme};

thread_local! {
    /// 列表滚动容器与行高，供键盘导航把焦点行滚进视口。
    static SCROLL: Cell<Option<(NodeId, f32)>> = const { Cell::new(None) };
    /// 双击判定：上一次点击的行与时刻。
    static LAST_CLICK: Cell<Option<(usize, Instant)>> = const { Cell::new(None) };
    /// 橡皮筋起点（窗口逻辑坐标），按下即记，超过阈值才真的开始框选。
    static ANCHOR: Cell<Option<(f32, f32)>> = const { Cell::new(None) };
    /// 进行中的橡皮筋矩形；非空时行区会画出蓝色半透明框。
    static BAND: Cell<Option<(f32, f32, f32, f32)>> = const { Cell::new(None) };
    /// 刚结束一次框选：紧随其后的点击回调要跳过，否则选区会被压回单个条目。
    static SUPPRESS: Cell<bool> = const { Cell::new(false) };
}

const COLS: [(&str, SortCol); 4] = [
    ("名称", SortCol::Name),
    ("修改日期", SortCol::Date),
    ("类型", SortCol::Type),
    ("大小", SortCol::Size),
];

#[derive(Clone, Copy, PartialEq)]
enum SortCol {
    Name,
    Date,
    Type,
    Size,
}

pub fn list_area() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let mode = state::view_mode();
    let id = add_node(
        Policy::Column { arrangement: Arrangement::Start, cross: CrossAxisAlignment::Stretch },
        Modifier::new().fill_max_size().background(colors.Surface, 0.0),
    );
    with_content_scope(id, move || {
        if mode == ViewMode::Details {
            header();
        }
        body(mode);
    });
    // 橡皮筋画在列表容器上：一个矩形，比每行各画一段的边框干净。
    let band_host = id;
    with_rt_pub(move |rt| {
        let n = &mut rt.nodes[band_host.index()];
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            let Some((x0, y0, x1, y1)) = BAND.get() else { return };
            let (l, t) = (x0.max(x), y0.max(y));
            let (r, bo) = (x1.min(x + w), y1.min(y + h));
            if r <= l || bo <= t {
                return;
            }
            b.fill_rect(l, t, r - l, bo - t, theme::band(dark));
            b.stroke_rrect(l, t, r - l, bo - t, 0.0, theme::band_edge(dark), 1.0);
        }));
        n.on_click = Some(Box::new(move || {
            // 空白处单击清空选区；框选收尾的那一下由 SUPPRESS 挡掉。
            if take_suppress() {
                return;
            }
            state::clear_selection();
        }));
    });
}

/// 列头：一整条 Canvas，点击按 x 命中列 → 排序（Win11 行为）。
fn header() {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let sort = state::sort_spec();
    let id = add_node(
        Policy::Leaf,
        Modifier::new()
            .fill_max_width()
            .height(theme::HEADER_H)
            .background(theme::strip(dark), 0.0),
    );
    let marks = [
        sort.key == crate::fs::entry::SortKey::Name,
        sort.key == crate::fs::entry::SortKey::Modified,
        sort.key == crate::fs::entry::SortKey::Type,
        sort.key == crate::fs::entry::SortKey::Size,
    ];
    let asc = sort.asc;
    let fg = colors.on_surface_variant;
    let head = theme::caption(fg);
    with_rt_pub(move |rt| {
        let n = &mut rt.nodes[id.index()];
        n.on_click = Some(Box::new(move || {
            let (lx, _) = last_click_local();
            let (_ax, _ay, w, _) = node_abs_rect(id);
            state::set_sort(match column_at(lx, w) {
                SortCol::Name => crate::fs::entry::SortKey::Name,
                SortCol::Date => crate::fs::entry::SortKey::Modified,
                SortCol::Type => crate::fs::entry::SortKey::Type,
                SortCol::Size => crate::fs::entry::SortKey::Size,
            });
        }));
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            let ty = y + (h - 14.0) * 0.5;
            let right = x + w - theme::ROW_PAD_R;
            let xs = [
                x + theme::NAME_X - 4.0,
                right - theme::COL_SIZE_W - theme::COL_TYPE_W - theme::COL_DATE_W,
                right - theme::COL_SIZE_W - theme::COL_TYPE_W + 6.0,
                right - theme::COL_SIZE_W + 6.0,
            ];
            for (i, (label, _)) in COLS.iter().enumerate() {
                b.draw_text(xs[i], ty, label, &head, 200.0);
                if marks[i] {
                    let cx = xs[i] + measure(label, &head) + 6.0;
                    let cy = y + h * 0.5;
                    if asc {
                        b.line(cx, cy + 3.0, cx, cy - 3.0, theme::accent(dark), 1.4);
                        b.line(cx - 2.6, cy - 0.6, cx, cy - 3.4, theme::accent(dark), 1.4);
                        b.line(cx + 2.6, cy - 0.6, cx, cy - 3.4, theme::accent(dark), 1.4);
                    } else {
                        b.line(cx, cy - 3.0, cx, cy + 3.0, theme::accent(dark), 1.4);
                        b.line(cx - 2.6, cy + 0.6, cx, cy + 3.4, theme::accent(dark), 1.4);
                        b.line(cx + 2.6, cy + 0.6, cx, cy + 3.4, theme::accent(dark), 1.4);
                    }
                }
            }
        }));
    });
}

fn column_at(lx: f32, w: f32) -> SortCol {
    let right = w - theme::ROW_PAD_R;
    let date_x = right - theme::COL_SIZE_W - theme::COL_TYPE_W - theme::COL_DATE_W;
    let type_x = right - theme::COL_SIZE_W - theme::COL_TYPE_W;
    let size_x = right - theme::COL_SIZE_W;
    if lx < date_x {
        SortCol::Name
    } else if lx < type_x {
        SortCol::Date
    } else if lx < size_x {
        SortCol::Type
    } else {
        SortCol::Size
    }
}

fn body(mode: ViewMode) {
    let dummy = remember(|| mutableStateOf(usize::MAX));
    let count = state::row_count();
    let (extent, rows) = match mode {
        ViewMode::Details | ViewMode::List => (theme::ROW_H, count.max(1)),
        ViewMode::LargeIcons | ViewMode::MediumIcons => {
            let (cw, ch) = mode.cell();
            let cols = grid_cols(cw).max(1);
            (ch, count.div_ceil(cols).max(1))
        }
    };
    let id = LazyColumn(
        Modifier::new().fill_max_width().weight(1.0, true),
        rows,
        dummy,
        extent,
        move |k| match mode {
            ViewMode::Details | ViewMode::List => row(k, mode, extent),
            _ => grid_row(k, mode),
        },
    );
    SCROLL.set(Some((id, extent)));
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
    let Some((list, extent)) = SCROLL.get() else { return false };
    let (vw, _) = compose::layout::viewport_size();
    let scale = if vw > 0.0 { win_w / vw } else { 1.0 };
    match ev {
        RawEvent::Press { x, y, button } => {
            SUPPRESS.set(false);
            ANCHOR.set(None);
            // 上一次拖拽若没收到 Release（鼠标被别的应用抢走），残留的框会吞掉接下来的点击。
            if BAND.take().is_some() {
                invalidate_draw_node(list);
            }
            if *button != 0 || blocked() {
                return false;
            }
            let (lx, ly) = (*x / scale, *y / scale);
            let (ax, ay, aw, ah) = node_abs_rect(list);
            // 右缘留 14px 给滚动条，否则拖滚动条会被当成开框。
            if lx >= ax && lx <= ax + aw - 14.0 && ly >= ay && ly <= ay + ah {
                ANCHOR.set(Some((lx, ly)));
            }
            false
        }
        RawEvent::Move { x, y } => {
            let Some((ax, ay)) = ANCHOR.get() else { return false };
            let (lx, ly) = (*x / scale, *y / scale);
            if BAND.get().is_none() && (lx - ax).abs().max((ly - ay).abs()) < 4.0 {
                return false;
            }
            let rect = (ax.min(lx), ay.min(ly), ax.max(lx), ay.max(ly));
            BAND.set(Some(rect));
            state::marquee_select(rows_in(list, rect, extent), input::mods().0);
            invalidate_draw_node(list);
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
            invalidate_draw_node(list);
            false
        }
        _ => false,
    }
}

/// 有浮层/编辑框在接管输入时不开框。
fn blocked() -> bool {
    state::rename_row().is_some()
        || state::address_edit()
        || menu::is_open()
        || state::quick_look_path().is_some()
        || state::props_path().is_some()
        || !state::conflict_entries().is_empty()
        || state::purge_request().is_some()
}

/// 框选收尾的那一下点击只用来吞事件：否则引擎会把选区压回落点上的单个条目。
fn take_suppress() -> bool {
    SUPPRESS.replace(false)
}

/// 命中矩形的条目路径。只遍历视口内的行/格，十万条目录也和可见行数成正比。
fn rows_in(list: NodeId, rect: (f32, f32, f32, f32), extent: f32) -> Vec<PathBuf> {
    let Some((off, _content, _view)) = scroll_metrics(list) else { return Vec::new() };
    let (lx, ly, lw, lh) = node_abs_rect(list);
    let count = state::row_count();
    let mut out = Vec::new();
    let mode = state::view_mode();
    let hit = |x0: f32, y0: f32, x1: f32, y1: f32| {
        rect.0 < x1 && x0 < rect.2 && rect.1 < y1 && y0 < rect.3
    };
    match mode {
        ViewMode::Details | ViewMode::List => {
            let last = ((off + lh) / extent).ceil() as usize + 1;
            for i in (off / extent).floor().max(0.0) as usize..count.min(last) {
                let y0 = ly + i as f32 * extent - off;
                if hit(lx, y0, lx + lw, y0 + extent) {
                    if let Some(e) = state::row_entry(i) {
                        out.push(e.path.clone());
                    }
                }
            }
        }
        _ => {
            let (cw, ch) = mode.cell();
            let cols = grid_cols(cw).max(1);
            let last = ((off + lh) / ch).ceil() as usize + 1;
            for r in (off / ch).floor().max(0.0) as usize..(count.div_ceil(cols)).min(last) {
                for c in 0..cols {
                    let i = r * cols + c;
                    if i >= count {
                        break;
                    }
                    let x0 = lx + c as f32 * cw;
                    let y0 = ly + r as f32 * ch - off;
                    if hit(x0, y0, x0 + cw, y0 + ch) {
                        if let Some(e) = state::row_entry(i) {
                            out.push(e.path.clone());
                        }
                    }
                }
            }
        }
    }
    out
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
    } else {
        Color::TRANSPARENT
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
            Modifier::new().fill_max_width().height(extent).background(bg, 4.0)
        },
    );
    let e2 = e.clone();
    with_content_scope(box_id, move || {
        let leaf = add_node(Policy::Leaf, Modifier::new().fill_max_size());
        paint_row(leaf, &e2, k, mode, colors, hovered, renaming);
        if renaming {
            rename_field(k);
        }
    });
}

/// 行绘制 + 交互（单击选中 / 双击打开 / 右键菜单）。
fn paint_row(
    leaf: NodeId,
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
    let dark = colors.is_dark();
    // 编辑框宽度按当前文本测量（绘制回调里读信号会错过重组）。
    let rename_w = if renaming { measure(&state::rename_text().read_clone(), &name_st) + 20.0 } else { 0.0 };
    let id = leaf;
    with_rt_pub(move |rt| {
        let n = &mut rt.nodes[id.index()];
        let click_path = path.clone();
        n.on_click = Some(Box::new(move || {
            let (ctrl, shift, _) = input::mods();
            if let Some(r) = state::rename_row() {
                let text = state::rename_text().read_clone();
                state::commit_rename(r, text);
            }
            if take_suppress() {
                return;
            }
            state::select_row(k, ctrl, shift);
            // 双击打开；Ctrl/Shift 的多选点击不触发打开。
            if !ctrl && !shift && double_click(k) {
                if is_dir {
                    state::navigate(&click_path);
                } else {
                    state::open_entry(&entry_snapshot(&click_path, is_dir));
                }
            }
        }));
        let menu_path = path.clone();
        n.on_secondary_click = Some(Box::new(move || {
            let (ctrl, _, _) = input::mods();
            if !ctrl || !state::row_is_selected_path(&menu_path) {
                state::select_row_only(&menu_path);
            }
            menu::open_at_cursor(file_menu(&menu_path));
        }));
        n.hover_handler = Some(Box::new(move |enter| hovered.set(enter)));
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            let icon_s = 16.0f32;
            let iy = y + (h - icon_s) * 0.5;
            icons::draw(b, x + 10.0, iy, icon_s, icon_s, g);
            if cut {
                // 图标没有透明度参数，用 Explorer 传统的虚线框表示「待移动」。
                dashed_rect(b, x + 4.0, y + 3.0, w - 8.0, h - 6.0, sub);
            }
            let right = x + w - theme::ROW_PAD_R;
            let (name_x, name_avail, ty) = match mode {
                ViewMode::Details => {
                    let date_x = right - theme::COL_SIZE_W - theme::COL_TYPE_W - theme::COL_DATE_W;
                    (x + theme::NAME_X, (date_x - 12.0 - (x + theme::NAME_X)).max(20.0), y + (h - 15.0) * 0.5)
                }
                ViewMode::List => (x + theme::NAME_X, (right - (x + theme::NAME_X)).max(20.0), y + (h - 15.0) * 0.5),
                _ => (x + theme::NAME_X, (right - (x + theme::NAME_X)).max(20.0), y + (h - 15.0) * 0.5),
            };
            let shown = theme::ellipsize(&name, &name_st, name_avail);
            if renaming {
                // 名字交给行内编辑框绘制，这里只画它的白底边框（Win11 同款）。
                let bh = 22.0f32;
                let by = y + (h - bh) * 0.5;
                let bw = rename_w.min(name_avail + 10.0).max(90.0);
                b.fill_rrect(name_x - 4.0, by, bw, bh, 3.0, Color::WHITE);
                b.stroke_rrect(name_x - 4.0, by, bw, bh, 3.0, theme::focus_ring(dark), 1.0);
            } else {
                if link {
                    b.stroke_rrect(name_x - 2.0, ty - 1.5, measure(&shown, &name_st) + 4.0, 16.0, 2.0, sub, 1.0);
                }
                b.draw_text(name_x, ty, &shown, &name_st, name_avail);
            }
            if mode == ViewMode::Details {
                let dxx = right - theme::COL_SIZE_W - theme::COL_TYPE_W - theme::COL_DATE_W;
                b.draw_text(dxx, ty, &date_text, &sub_st, theme::COL_DATE_W - 8.0);
                let txx = right - theme::COL_SIZE_W - theme::COL_TYPE_W + 6.0;
                b.draw_text(txx, ty, &type_text, &sub_st, theme::COL_TYPE_W - 14.0);
                let sw = measure(&size_text, &sub_st);
                b.draw_text(right - sw, ty, &size_text, &sub_st, sw + 2.0);
            }
        }));
    });
}

fn entry_snapshot(path: &PathBuf, is_dir: bool) -> FsEntry {
    state::entry_at(path).unwrap_or_else(|| FsEntry {
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        path: path.clone(),
        is_dir,
        is_link: false,
        hidden: false,
        size: 0,
        mtime_ms: 0,
        ext: path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
        virtual_item: false,
        virtual_type: None,
        size_known: false,
        glyph: None,
    })
}

fn double_click(k: usize) -> bool {
    let now = Instant::now();
    let hit = match LAST_CLICK.get() {
        Some((last_k, last_t)) => {
            last_k == k && now.duration_since(last_t) < Duration::from_millis(450)
        }
        None => false,
    };
    LAST_CLICK.set(Some((k, now)));
    hit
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

/// 网格的一行 = 若干单元格。
fn grid_row(k: usize, mode: ViewMode) {
    let (cw, ch) = mode.cell();
    let cols = grid_cols(cw).max(1);
    let id = add_node(
        Policy::Row { arrangement: Arrangement::Start, cross: CrossAxisAlignment::Start },
        Modifier::new().fill_max_width().height(ch),
    );
    with_content_scope(id, move || {
        for c in 0..cols {
            let idx = k * cols + c;
            let cell_bg = {
                let colors = theme_colors();
                if state::row_is_selected(idx) {
                    theme::selected(!state::address_edit(), colors.is_dark())
                } else {
                    Color::TRANSPARENT
                }
            };
            let node = add_node(
                Policy::Leaf,
                Modifier::new()
                    .width(cw)
                    .height(ch)
                    .background(cell_bg, 4.0)
                    .padding_ltrb(4.0, 3.0, 4.0, 3.0),
            );
            let Some(e) = state::row_entry(idx) else { continue };
            let colors = theme_colors();
            let g = icons::glyph_for(&e);
            let name = e.name.clone();
            let path = e.path.clone();
            let is_dir = e.is_dir;
            let cut = state::is_cut(&path);
            let fg = colors.on_surface.with_alpha(if cut { 0.45 } else { 1.0 });
            let st = theme::caption(fg);
            let icon_s = if mode == ViewMode::LargeIcons { 40.0 } else { 26.0 };
            let i = idx;
            with_rt_pub(move |rt| {
                let n = &mut rt.nodes[node.index()];
                let click_path = path.clone();
                n.on_click = Some(Box::new(move || {
                    let (ctrl, shift, _) = input::mods();
                    if take_suppress() {
                        return;
                    }
                    state::select_row(i, ctrl, shift);
                    if !ctrl && !shift && double_click(i) {
                        if is_dir {
                            state::navigate(&click_path);
                        } else {
                            state::open_entry(&entry_snapshot(&click_path, is_dir));
                        }
                    }
                }));
                let menu_path = path.clone();
                n.on_secondary_click = Some(Box::new(move || {
                    state::select_row_only(&menu_path);
                    menu::open_at_cursor(file_menu(&menu_path));
                }));
                n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
                    if cut {
                        dashed_rect(b, x + 6.0, y + 5.0, w - 12.0, h - 10.0, fg);
                    }
                    icons::draw(b, x + (w - icon_s) * 0.5, y + h * 0.12, icon_s, icon_s, g);
                    let avail = w - 6.0;
                    let shown = theme::ellipsize(&name, &st, avail);
                    let tw = measure(&shown, &st);
                    b.draw_text(x + (w - tw) * 0.5, y + h * 0.12 + icon_s + 6.0, &shown, &st, avail);
                }));
            });
        }
    });
}

fn rename_field(k: usize) {
    let colors = theme_colors();
    let st = state::rename_text();
    let node = add_node(
        Policy::Box(Alignment::CenterStart),
        Modifier::new()
            .fill_max_size()
            .padding_ltrb(theme::NAME_X - 2.0, 2.0, theme::RENAME_RIGHT, 2.0),
    );
    with_content_scope(node, move || {
        let field = BareTextField(st.clone(), "", Modifier::new().fill_max_width());
        let _ = field;
        let row = k;
        set_on_submit(st, move || {
            let text = state::rename_text().read_clone();
            state::commit_rename(row, text);
        });
        let _ = colors;
    });
    if state::take_field_focus(state::Field::Rename) {
        ctl::grab_field(node);
    }
}

/// 键盘导航时把焦点行滚进视口。
fn keep_focus_visible() {
    let Some((id, extent)) = SCROLL.get() else { return };
    if state::row_count() == 0 {
        return;
    }
    let row = state::focus_row_index() as f32;
    let Some((off, content, view)) = scroll_metrics(id) else { return };
    // 重组中途视口/内容高度还是 0，此时按公式算会把列表莫名其妙滚走。
    if view <= 0.0 || content <= 0.0 {
        return;
    }
    let mode = state::view_mode();
    let top = match mode {
        ViewMode::Details | ViewMode::List => row * extent,
        ViewMode::LargeIcons | ViewMode::MediumIcons => {
            let (cw, ch) = mode.cell();
            (row / grid_cols(cw).max(1) as f32).floor() * ch
        }
    };
    let h = extent;
    if top < off {
        scroll_by(id, top - off - h * 0.5);
    } else if top + h > off + view {
        scroll_by(id, top + h - off - view + h * 0.5);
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
    let id = add_node(
        Policy::Leaf,
        Modifier::new().fill_max_width().height(120.0),
    );
    let st = theme::body(colors.on_surface_variant);
    with_rt_pub(move |rt| {
        rt.nodes[id.index()].draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, _h| {
            let tw = measure(&msg, &st);
            b.draw_text(x + (w - tw) * 0.5, y + 24.0, &msg, &st, tw);
        }));
    });
}

// ══════════════════════════════ 右键菜单 ══════════════════════════════

use crate::fs::entry::SortKey;
use menu::{Act, MItem, SortAct};

/// 文件/文件夹右键菜单。
pub fn file_menu(path: &PathBuf) -> Vec<Vec<MItem>> {
    let e = state::entry_at(path);
    let is_dir = e.as_ref().map(|x| x.is_dir).unwrap_or_else(|| path.is_dir());
    let multi = state::selected_count() > 1;
    let top = vec![
        MItem::new("打开", Act::Open).hint("Enter").at(Some(path.clone())),
        MItem::new("在新建标签中打开", Act::OpenTab)
            .if_enabled(is_dir)
            .at(Some(path.clone())),
        MItem::new("重命名", Act::Rename).hint("F2").at(Some(path.clone())),
    ];
    let mut edit = vec![
        MItem::new("剪切", Act::Cut).hint("Ctrl+X"),
        MItem::new("复制", Act::Copy).hint("Ctrl+C"),
        MItem::new("粘贴", Act::Paste).if_enabled(state::has_clipboard()).hint("Ctrl+V"),
        MItem::new("删除", Act::Delete).hint("Del"),
        MItem::new("永久删除", Act::DeletePerm).hint("Shift+Del"),
    ];
    if multi {
        edit.remove(2);
    }
    let mut tools = vec![
        MItem::new("在文件资源管理器中显示", Act::OpenExplorer),
        MItem::new("在终端中打开", Act::OpenTerminal),
        MItem::new("复制文件路径", Act::CopyPath),
        MItem::new("属性", Act::Props).hint("Alt+Enter").at(Some(path.clone())),
    ];
    if !is_dir {
        tools.insert(0, MItem::new("快速预览", Act::QuickLook).hint("空格"));
        tools.push(MItem::new("计算大小", Act::ComputeSize).at(Some(path.clone())));
    }
    // 递归搜索的结果散落在各层子目录，需要能跳回它所在的文件夹。
    if state::in_search() {
        if let Some(parent) = path.parent() {
            tools.insert(
                0,
                MItem::new("打开文件位置", Act::Go).at(Some(parent.to_path_buf())),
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
    let mut view: Vec<MItem> = modes
        .iter()
        .map(|m| MItem::new(m.label(), Act::View(*m)).check(state::view_mode() == *m))
        .collect();
    view.push(MItem::new("显示隐藏的项目", Act::ToggleHidden).check(state::hidden_shown()));
    vec![
        vec![
            MItem::new("新建文件夹", Act::NewFolder).hint("Ctrl+Shift+N"),
            MItem::new("新建文本文档", Act::NewFile),
        ],
        vec![
            MItem::new("粘贴", Act::Paste).if_enabled(state::has_clipboard()).hint("Ctrl+V"),
            MItem::new("刷新", Act::Refresh).hint("F5"),
            MItem::new("撤销", Act::Undo).if_enabled(state::can_undo()).hint("Ctrl+Z"),
            MItem::new("重做", Act::Redo).if_enabled(state::can_redo()).hint("Ctrl+Y"),
        ],
        vec![
            MItem::new("全选", Act::SelectAll).hint("Ctrl+A"),
            MItem::new("反选", Act::Invert).hint("Ctrl+I"),
        ],
        vec![
            MItem::new("在文件资源管理器中显示", Act::Reveal).at(Some(cur.clone())),
            MItem::new("在终端中打开", Act::OpenTerminal),
        ],
        vec![MItem::new("属性", Act::Props)],
        view,
    ]
}

/// 工具栏「新建」下拉。
pub fn new_menu() -> Vec<Vec<MItem>> {
    let dir_ok = !state::is_virtual(&state::current_path());
    vec![vec![
        MItem::new("文件夹", Act::NewFolder).if_enabled(dir_ok),
        MItem::new("文本文档", Act::NewFile).if_enabled(dir_ok),
    ]]
}

/// 工具栏「排序方式」下拉。
pub fn sort_menu() -> Vec<Vec<MItem>> {
    let s = state::sort_spec();
    let mut items = vec![
        sort_item("名称", SortKey::Name, s.key, s.asc),
        sort_item("修改日期", SortKey::Modified, s.key, s.asc),
        sort_item("类型", SortKey::Type, s.key, s.asc),
        sort_item("大小", SortKey::Size, s.key, s.asc),
    ];
    items.extend(vec![
        MItem::new("递增", Act::Sort(SortAct::Asc(true))).check(s.asc),
        MItem::new("递减", Act::Sort(SortAct::Asc(false))).check(!s.asc),
        MItem::new("文件夹置顶", Act::Sort(SortAct::FoldersFirst(true))).check(s.folders_first),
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
        [ViewMode::Details, ViewMode::LargeIcons, ViewMode::MediumIcons, ViewMode::List]
            .iter()
            .map(|v| MItem::new(v.label(), Act::View(*v)).check(m == *v))
            .collect(),
        vec![
            MItem::new("显示隐藏的项目", Act::ToggleHidden).check(state::hidden_shown()),
            MItem::new("预览窗格", Act::TogglePreview).check(state::preview_open()).hint("Ctrl+P"),
            MItem::new("深色主题", Act::ToggleDark).check(state::is_dark()),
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
    .map(|c| MItem::new(c.label(), Act::Category(*c)).check(*c == cur))
    .collect::<Vec<_>>()
    .chunks(4)
    .map(|s| s.to_vec())
    .collect()
}
