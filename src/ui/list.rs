//! 文件列表：rustmp 版用 DrawCmd 直接画表头和行，命中矩形走 registerHit。

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

use rustmp::runtime::runtime::interaction::InteractionKey;
use rustmp::material3::prelude::{
    InputField, InputFieldState, currentColorScheme, mutableStateOf, remember,
};

use crate::fs::entry::SortKey;
use crate::fs::format;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, MainLazy};

use super::{widgets, focus, icons, menu};

pub const ROW_H: f32 = 28.0;
pub const HEADER_H: f32 = 32.0;

/// 网格单元格每边留白：`24px` 的格间空白用于起手拖框选，避免按下即落在文件命中区。
const GRID_GAP_MARGIN: f32 = 12.0;

/// 大/中图标单元格尺寸统一来源；绘制、命中、框选、滚动条都用它，避免各自硬编码。
fn grid_cell_size(medium: bool) -> (f32, f32) {
    if medium { (110.0, 136.0) } else { (130.0, 156.0) }
}

/// 网格可用宽度：与框选命中共用同一套视口换算。
fn grid_pane_width() -> f32 {
    let (vw, _) = state::viewport();
    let sw = super::shell::sidebar_width(vw);
    let preview = if state::peek(|m| m.show_preview) {
        super::shell::preview_width(vw)
    } else {
        0.0
    };
    (vw - sw - preview).max(200.0)
}

fn grid_cols(medium: bool) -> usize {
    let (cw, _) = grid_cell_size(medium);
    ((grid_pane_width() / cw).floor() as usize).max(1)
}

/// 当前视图的列数：键盘导航与绘制共用，避免硬编码旧格子宽度导致方向键跳错项。
pub fn grid_column_count() -> usize {
    match state::view_mode() {
        state::ViewMode::LargeIcons => grid_cols(false),
        state::ViewMode::MediumIcons => grid_cols(true),
        _ => 1,
    }
}

/// 网格视图 SCROLL 上限：最后一行贴底时的起始项（按整行对齐）。
/// 滚轮、绘制与滚动条共用，避免三者上限漂移；滚到底时没有更多文件，滑块正好到底。
fn grid_max_scroll(cols: usize, visible: usize, count: usize) -> usize {
    let cols = cols.max(1);
    let total_rows = count.div_ceil(cols);
    let visible_rows = visible / cols;
    total_rows.saturating_sub(visible_rows) * cols
}

/// 网格滚动位置必须对齐到整行，否则顶行会残留上一行的一部分。
fn grid_scroll_start(cols: usize, visible: usize, count: usize) -> usize {
    let cols = cols.max(1);
    let raw = SCROLL.with(|s| s.get()).min(grid_max_scroll(cols, visible, count));
    raw / cols * cols
}

const GRID_LABEL_SIZE: f32 = 11.0;
const GRID_LABEL_LINE_H: f32 = 14.0;
const GRID_LABEL_GAP: f32 = 3.0;

/// 图标区域尺寸与顶部留白。
fn grid_icon_box(medium: bool) -> (f32, f32, f32) {
    if medium { (56.0, 49.0, 24.0) } else { (80.0, 70.0, 28.0) }
}

/// 网格项的精确命中矩形（单元格局部坐标）：图标矩形 + 每一行文字的实际占宽。
/// 只有这些矩形算「点中文件」，其余区域包括格子内空白都属于空白区。
fn grid_item_hit_rects(cell_w: f32, name: &str, medium: bool) -> Vec<(f32, f32, f32, f32)> {
    let (icon_w, icon_h, icon_top) = grid_icon_box(medium);
    let mut rects = vec![((cell_w - icon_w) / 2.0, icon_top, icon_w, icon_h)];
    let label_w = cell_w - 2.0 * GRID_GAP_MARGIN - 4.0;
    let label_y = icon_top + icon_h + GRID_LABEL_GAP;
    for (li, line) in wrap_label(name, label_w, GRID_LABEL_SIZE, 3).iter().enumerate() {
        let tw = text_width(line, GRID_LABEL_SIZE);
        // 文字命中左右各放 2px、上下各放 1px，避免字宽估算误差导致点不中。
        rects.push((
            (cell_w - tw - 4.0) / 2.0,
            label_y + li as f32 * GRID_LABEL_LINE_H - 1.0,
            tw + 4.0,
            GRID_LABEL_LINE_H + 2.0,
        ));
    }
    rects
}

static LAST_CLICK: MainLazy<RefCell<(usize, Instant)>> =
    MainLazy::new(|| RefCell::new((usize::MAX, Instant::now())));

/// 可见窗口的起始行号；滚轮和键盘都改它。
static SCROLL: MainLazy<Cell<usize>> = MainLazy::new(|| Cell::new(0));

/// 框选矩形（列表局部坐标）：`(x0, y0, x1, y1)`。
static MARQUEE: MainLazy<RefCell<Option<(f32, f32, f32, f32)>>> =
    MainLazy::new(|| RefCell::new(None));

/// 拖动过程中命中的路径：视图侧预览，不进 Model，松开才由 `Intent::Marquee` 正式选中。
static MARQUEE_PREVIEW: MainLazy<RefCell<HashSet<PathBuf>>> =
    MainLazy::new(|| RefCell::new(HashSet::new()));

pub fn begin_marquee(x: f32, y: f32) {
    MARQUEE.with(|m| *m.borrow_mut() = Some((x, y, x, y)));
    MARQUEE_PREVIEW.with(|p| p.borrow_mut().clear());
}

/// 本次左键按下是否落在空白区（可能只是单击，也可能拖成框选）。
pub fn is_marquee_active() -> bool {
    MARQUEE.with(|m| m.borrow().is_some())
}

pub fn move_marquee(x: f32, y: f32) {
    let rect = MARQUEE.with(|m| {
        let mut m = m.borrow_mut();
        let Some(rect) = m.as_mut() else { return None };
        rect.2 = x;
        rect.3 = y;
        Some(*rect)
    });
    let Some((x0, y0, x1, y1)) = rect else { return };
    if (x0 - x1).abs() + (y0 - y1).abs() < 6.0 {
        MARQUEE_PREVIEW.with(|p| p.borrow_mut().clear());
        return;
    }
    let hits = marquee_hits(x0.min(x1), x0.max(x1), y0.min(y1), y0.max(y1))
        .into_iter()
        .collect();
    MARQUEE_PREVIEW.with(|p| *p.borrow_mut() = hits);
    // 视图侧预览不进 Model，只通知组合域重算，让框线/实时底色跟手。
    state::bump();
}

pub fn cancel_marquee() {
    MARQUEE.with(|m| *m.borrow_mut() = None);
    MARQUEE_PREVIEW.with(|p| p.borrow_mut().clear());
    state::bump();
}

/// 当前拖框预览命中的路径快照；绘制时与正式选中集合并，给实时底色。
pub fn marquee_preview() -> HashSet<PathBuf> {
    MARQUEE_PREVIEW.with(|p| p.borrow().clone())
}

#[derive(Clone)]
struct DragState {
    paths: Vec<PathBuf>,
    start: (f32, f32),
    current: (f32, f32),
    active: bool,
    dest: Option<PathBuf>,
}

static ITEM_DRAG: MainLazy<RefCell<Option<DragState>>> = MainLazy::new(|| RefCell::new(None));
static SUPPRESS: MainLazy<Cell<bool>> = MainLazy::new(|| Cell::new(false));

pub fn take_suppress() -> bool {
    SUPPRESS.with(|s| s.replace(false))
}

pub fn begin_item_drag(paths: Vec<PathBuf>, x: f32, y: f32) {
    ITEM_DRAG.with(|d| {
        *d.borrow_mut() = Some(DragState {
            paths,
            start: (x, y),
            current: (x, y),
            active: false,
            dest: None,
        });
    });
}

pub fn move_item_drag(x: f32, y: f32, dest: Option<PathBuf>) {
    ITEM_DRAG.with(|d| {
        if let Some(state) = d.borrow_mut().as_mut() {
            state.current = (x, y);
            if (x - state.start.0).abs() + (y - state.start.1).abs() > 8.0 {
                state.active = true;
            }
            state.dest = dest;
        }
    });
}

pub fn end_item_drag() -> Option<(Vec<PathBuf>, PathBuf)> {
    let state = ITEM_DRAG.with(|d| d.borrow_mut().take())?;
    if !state.active {
        return None;
    }
    let dest = state.dest?;
    SUPPRESS.with(|s| s.set(true));
    Some((state.paths, dest))
}

pub fn drag_hint() -> Option<(f32, f32, String)> {
    ITEM_DRAG.with(|d| {
        let state = d.borrow();
        let state = state.as_ref()?;
        if !state.active {
            return None;
        }
        let mut label = format!("移动 {} 项", state.paths.len());
        if let Some(dest) = &state.dest {
            let name = dest.file_name().map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| dest.to_string_lossy().into_owned());
            label.push_str(&format!(" 到 “{name}”"));
        }
        Some((state.current.0, state.current.1, label))
    })
}

pub fn drag_destination() -> Option<PathBuf> {
    ITEM_DRAG.with(|d| d.borrow().as_ref().and_then(|s| s.dest.clone()))
}

/// 矩形命中的路径：拖动预览与松开收口共用，保证实时底色与最终选中一致。
fn marquee_hits(left: f32, right: f32, top: f32, bottom: f32) -> Vec<PathBuf> {
    let (vw, vh) = state::viewport();
    let sw = super::shell::sidebar_width(vw);
    let preview = if state::peek(|m| m.show_preview) { super::shell::preview_width(vw) } else { 0.0 };
    let w = (vw - sw - preview).max(200.0);
    let h = (vh - 40.0 - 46.0 - 40.0 - 26.0).max(0.0);
    let count = state::row_count();
    let mut paths = Vec::new();
    match state::view_mode() {
        state::ViewMode::LargeIcons | state::ViewMode::MediumIcons => {
            let medium = state::view_mode() == state::ViewMode::MediumIcons;
            let (cw, ch) = grid_cell_size(medium);
            let cols = ((w / cw).floor() as usize).max(1);
            let rows = ((h / ch).ceil() as usize).max(1);
            let start = grid_scroll_start(cols, cols * rows, count);
            for i in 0..(cols * rows).min(count.saturating_sub(start)) {
                let Some(e) = state::row_entry(start + i) else { continue };
                let cell_x = (i % cols) as f32 * cw;
                let cell_y = (i / cols) as f32 * ch;
                // 框选同样只认图标/文字：矩形经过格子空白不会选中该项。
                let hit = grid_item_hit_rects(cw, e.display_name(), medium).into_iter().any(|(rx, ry, rw, rh)| {
                    cell_x + rx < right && cell_x + rx + rw > left
                        && cell_y + ry < bottom && cell_y + ry + rh > top
                });
                if hit {
                    paths.push(e.path);
                }
            }
        }
        state::ViewMode::List => {
            let rh = 24.0f32;
            let visible = ((h / rh).floor() as usize).max(1);
            let start = scroll_start(count, visible);
            for i in 0..visible.min(count.saturating_sub(start)) {
                let ry = i as f32 * rh;
                if ry < bottom && ry + rh > top {
                    if let Some(e) = state::row_entry(start + i) {
                        paths.push(e.path);
                    }
                }
            }
        }
        state::ViewMode::Details => {
            let visible = ((h - HEADER_H) / ROW_H).floor().max(0.0) as usize;
            let start = scroll_start(count, visible);
            for i in 0..visible.min(count.saturating_sub(start)) {
                let ry = HEADER_H + i as f32 * ROW_H;
                if ry < bottom && ry + ROW_H > top {
                    if let Some(e) = state::row_entry(start + i) {
                        paths.push(e.path);
                    }
                }
            }
        }
    }
    paths
}

/// 框选收口：返回矩形命中的路径；没有形成有效拖动则为 None。
pub fn end_marquee() -> Option<Vec<PathBuf>> {
    let rect = MARQUEE.with(|m| m.borrow_mut().take())?;
    let (x0, y0, x1, y1) = rect;
    MARQUEE_PREVIEW.with(|p| p.borrow_mut().clear());
    state::bump();
    if (x0 - x1).abs() + (y0 - y1).abs() < 6.0 {
        return None;
    }
    Some(marquee_hits(x0.min(x1), x0.max(x1), y0.min(y1), y0.max(y1)))
}

pub fn draw_drag_ghost(x: f32, y: f32) {
    let Some((dx, dy, label)) = drag_hint() else { return };
    let c = currentColorScheme();
    let w = label.chars().count() as f32 * 7.0 + 20.0;
    let rx = x + dx + 12.0;
    let ry = y + dy + 12.0;
    widgets::rrect(rx, ry, w, 26.0, 6.0, c.surfaceContainer);
    widgets::text(&label, rx + 10.0, ry + 6.0, 12.0, c.onSurface);
}

pub fn draw_marquee(x: f32, y: f32) {
    let Some((x0, y0, x1, y1)) = MARQUEE.with(|m| *m.borrow()) else { return };
    if (x0 - x1).abs() + (y0 - y1).abs() < 6.0 {
        return;
    }
    let c = currentColorScheme();
    let rx = x + x0.min(x1);
    let ry = y + y0.min(y1);
    let rw = (x0 - x1).abs();
    let rh = (y0 - y1).abs();
    widgets::rect(rx, ry, rw, rh, [c.primary[0], c.primary[1], c.primary[2], 0.18]);
    // 细边框用四条 1px 矩形，避免依赖描边 API。
    widgets::rect(rx, ry, rw, 1.0, c.primary);
    widgets::rect(rx, ry + rh - 1.0, rw, 1.0, c.primary);
    widgets::rect(rx, ry, 1.0, rh, c.primary);
    widgets::rect(rx + rw - 1.0, ry, 1.0, rh, c.primary);
}

pub fn scroll_by_rows(delta: i32) {
    let mode = state::view_mode();
    let grid = matches!(mode, state::ViewMode::LargeIcons | state::ViewMode::MediumIcons);
    let step = if grid {
        // 大中视图一次滚一整行；SCROLL 以「项」为单位，所以步长是列数。
        grid_cols(mode == state::ViewMode::MediumIcons) as i32
    } else {
        1
    };
    let changed = SCROLL.with(|s| {
        let cur = s.get() as i32;
        let next = (cur + delta * step).max(0) as usize;
        let next = if grid { next / step.max(1) as usize * step.max(1) as usize } else { next };
        let changed = next != s.get();
        s.set(next);
        changed
    });
    if changed {
        state::bump();
    }
}

pub fn scroll_by_pixels(dy: f32) {
    // 鼠标滚轮每个 tick 固定一行：不同系统给的像素量差异很大，按像素换算会
    // 出现一次滚两行；这里只看方向，步长由 scroll_by_rows 按视图处理。
    if dy.abs() < 0.1 {
        return;
    }
    scroll_by_rows(if dy > 0.0 { 1 } else { -1 });
}

pub fn reset_scroll() {
    SCROLL.with(|s| s.set(0));
}

/// 测试与诊断用：当前滚动起始位置。
pub fn scroll_offset() -> usize {
    SCROLL.with(|s| s.get())
}

fn scroll_start(count: usize, visible: usize) -> usize {
    SCROLL.with(|s| s.get().min(count.saturating_sub(visible)))
}

fn list_key(_: &InteractionKey) -> bool {
    false
}

fn claim_focus() {
    focus::claim(focus::LIST, focus::FocusKind::Table, list_key);
}

fn row_click(row: usize) {
    if take_suppress() {
        return;
    }
    claim_focus();
    let now = Instant::now();
    let double = {
        LAST_CLICK.with(|last| {
            let mut last = last.borrow_mut();
            let hit = last.0 == row && now.duration_since(last.1).as_millis() < 400;
            *last = (row, now);
            hit
        })
    };
    let (ctrl, shift) = state::mods();
    dispatch(Intent::ClickRow { row, ctrl, shift });
    if double {
        if let Some(e) = state::row_entry(row) {
            dispatch(Intent::Open {
                path: e.path,
                is_dir: e.is_dir,
            });
        }
    }
}

pub fn row_context(row: usize) {
    claim_focus();
    if let Some(e) = state::row_entry(row) {
        // 对齐资源管理器：右键已选中的项保持多选，只把焦点挪过去；
        // 右键未选中的项才塌缩成单选。这样「重命名」改的是右键那项，
        // 复制/删除等仍作用于整个选中集。
        let in_selection = state::peek(|m| m.tab().selected.contains(&e.path));
        if in_selection {
            dispatch(Intent::FocusPath(e.path));
        } else {
            dispatch(Intent::SelectPath(e.path));
        }
    }
    menu::open_context_at(menu::ContextTarget::File);
}

fn focused_index() -> usize {
    let count = state::row_count();
    let focus = state::peek(|m| m.tab().focus.clone());
    (0..count).find(|&i| {
        state::row_entry(i).is_some_and(|e| focus.as_deref() == Some(e.path.as_path()))
    }).unwrap_or(0)
}

fn grid_start(cols: usize, visible_rows: usize, count: usize, focus_idx: usize) -> usize {
    let visible = cols * visible_rows;
    let start = grid_scroll_start(cols, visible, count);
    // 只有键盘导航要跟随焦点；滚轮滚动时保持用户滚动到的位置，别被拽回顶部。
    if !state::focus_scroll() {
        return start;
    }
    let focus_row = focus_idx / cols;
    let start_row = start / cols;
    if focus_row < start_row {
        set_scroll(focus_row * cols);
    } else if focus_row >= start_row + visible_rows {
        set_scroll((focus_row + 1).saturating_sub(visible_rows) * cols);
    }
    grid_scroll_start(cols, visible, count)
}

fn set_scroll(value: usize) {
    SCROLL.with(|s| s.set(value));
}

/// 把窗口内坐标换算成可见行号；超出内容返回 None。
pub fn row_at(x: f32, y: f32, left: f32, top: f32, width: f32) -> Option<usize> {
    let count = state::row_count();
    if matches!(state::view_mode(), state::ViewMode::LargeIcons | state::ViewMode::MediumIcons) {
        let medium = state::view_mode() == state::ViewMode::MediumIcons;
        let (cell_w, cell_h) = grid_cell_size(medium);
        if x < left || y < top { return None; }
        let cols = ((width / cell_w).floor() as usize).max(1);
        let rows = ((height_hint() / cell_h).ceil() as usize).max(1);
        let start = grid_start(cols, rows, count, focused_index());
        let col = ((x - left) / cell_w).floor() as usize;
        let row = ((y - top) / cell_h).floor() as usize;
        if col >= cols { return None; }
        let i = start + row * cols + col;
        if i >= count { return None; }
        let e = state::row_entry(i)?;
        let lx = x - left - col as f32 * cell_w;
        let ly = y - top - row as f32 * cell_h;
        let hit = grid_item_hit_rects(cell_w, e.display_name(), medium).into_iter().any(|(rx, ry, rw, rh)| {
            lx >= rx && lx <= rx + rw && ly >= ry && ly <= ry + rh
        });
        return hit.then_some(i);
    }
    if y < top + HEADER_H {
        return None;
    }
    let visible = (height_hint() / ROW_H).floor().max(1.0) as usize;
    let start = scroll_start(count, visible);
    let i = start + ((y - top - HEADER_H) / ROW_H).floor() as usize;
    (i < count).then_some(i)
}

fn height_hint() -> f32 {
    let (_, vh) = state::viewport();
    (vh - 40.0 - 46.0 - 40.0 - 26.0).max(0.0)
}

fn icon_for(e: &crate::fs::entry::FsEntry) -> &'static str {
    if e.is_dir {
        icons::FOLDER
    } else {
        match e.ext.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => icons::IMAGE,
            "mp4" | "mkv" | "avi" | "webm" => icons::VIDEO,
            "mp3" | "wav" | "flac" | "ogg" => icons::AUDIO,
            "zip" | "rar" | "7z" | "tar" | "gz" => icons::ARCHIVE,
            "rs" | "py" | "js" | "ts" | "c" | "cpp" | "sh" => icons::CODE,
            _ => icons::FILE,
        }
    }
}

/// 估算文本宽度：ASCII 约 0.62 em（框架默认 0.55 偏窄，实测会溢出底色，故留余量），
/// 中文等宽字符按 1 em。
pub fn text_width(s: &str, size: f32) -> f32 {
    s.chars().map(|c| if c.is_ascii() { 0.62 } else { 1.0 }).sum::<f32>() * size
}

/// 把文件名按格子宽度折成最多 `max_lines` 行，每行居中；超出部分末行加省略号。
/// 按「字符」贪心折行（不拆词），中文按整字宽参与。
pub fn wrap_label(name: &str, max_width: f32, size: f32, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut width = 0.0f32;
    for c in name.chars() {
        let cw = if c.is_ascii() { 0.62 } else { 1.0 } * size;
        if !current.is_empty() && width + cw > max_width {
            lines.push(std::mem::take(&mut current));
            width = 0.0;
        }
        current.push(c);
        width += cw;
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            let mut trimmed = String::new();
            let mut tw = 0.0f32;
            let ellipsis = text_width("…", size);
            for c in last.chars() {
                let cw = if c.is_ascii() { 0.62 } else { 1.0 } * size;
                if tw + cw + ellipsis > max_width {
                    break;
                }
                trimmed.push(c);
                tw += cw;
            }
            *last = format!("{trimmed}…");
        }
    }
    lines
}

fn draw_grid(x: f32, y: f32, w: f32, h: f32, medium: bool) {
    let c = currentColorScheme();
    // 图标区域宽高比对齐参考图：w/h≈1.143，整体占满该区域。
    let (cell_w, cell_h) = grid_cell_size(medium);
    let (icon_w, icon_h, icon_top) = grid_icon_box(medium);
    let cols = ((w / cell_w).floor() as usize).max(1);
    let rows_visible = ((h / cell_h).ceil() as usize).max(1);
    let shown = cols * rows_visible;
    let count = state::row_count();
    let start = grid_start(cols, rows_visible, count, focused_index());
    let selected = state::selected_paths();
    let preview = marquee_preview();

    for i in 0..shown.min(count.saturating_sub(start)) {
        let row = start + i;
        let Some(e) = state::row_entry(row) else { continue };
        let cx = x + (i % cols) as f32 * cell_w;
        let cy = y + (i / cols) as f32 * cell_h;
        let is_selected = selected.contains(&e.path) || preview.contains(&e.path);
        if is_selected {
            // 每边留 12px，单元格之间形成 24px 空白，便于起手拖框选。
            widgets::rrect(cx + GRID_GAP_MARGIN, cy + GRID_GAP_MARGIN,
                cell_w - 2.0 * GRID_GAP_MARGIN, cell_h - 2.0 * GRID_GAP_MARGIN,
                8.0, c.primaryContainer);
        }
        let ix = cx + (cell_w - icon_w) / 2.0;
        let iy = cy + icon_top;
        let is_image = matches!(e.ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp" | "ico" | "webp");
        if !(is_image && super::image::draw_fit(&e.path, ix, iy, icon_w, icon_h)) {
            icons::entry_icon_wh(&e, ix, iy, icon_w, icon_h);
        }
        let label_y = iy + icon_h + GRID_LABEL_GAP;
        // 折行宽度收在选中底色以内并留 2px 内边距，避免末字符露到底色外。
        let lines = wrap_label(e.display_name(), cell_w - 2.0 * GRID_GAP_MARGIN - 4.0, GRID_LABEL_SIZE, 3);
        for (li, line) in lines.iter().enumerate() {
            let tw = text_width(line, GRID_LABEL_SIZE);
            widgets::text(line, cx + (cell_w - tw).max(0.0) / 2.0,
                label_y + li as f32 * GRID_LABEL_LINE_H, GRID_LABEL_SIZE, c.onSurface);
        }
        // 只给图标和文字行登记点击；格子内其它区域保持空白，可供拖框选起手。
        let row_i = row;
        for (rx, ry, rw, rh) in grid_item_hit_rects(cell_w, e.display_name(), medium) {
            widgets::click(cx + rx, cy + ry, rw, rh, move || row_click(row_i));
        }
    }
}

/// 列表视图：紧凑单行，只显示图标与名称，区别于详情表格。
/// 就地改名输入框：覆盖在网格格子/列表行的名称区域，Enter 提交、Esc 取消。
pub fn draw_rename_overlay(x: f32, y: f32, w: f32, h: f32) {
    let Some(row) = state::rename_row() else { return };
    let count = state::row_count();
    let mode = state::view_mode();
    let (rx, ry, rw, rh) = match mode {
        state::ViewMode::LargeIcons | state::ViewMode::MediumIcons => {
            let (cell_w, cell_h) = grid_cell_size(mode == state::ViewMode::MediumIcons);
            let cols = ((w / cell_w).floor() as usize).max(1);
            let visible_rows = ((h / cell_h).ceil() as usize).max(1);
            let start = grid_scroll_start(cols, cols * visible_rows, count);
            if row < start || row >= start + cols * visible_rows {
                return;
            }
            let i = row - start;
            (
                x + (i % cols) as f32 * cell_w + GRID_GAP_MARGIN,
                y + (i / cols) as f32 * cell_h + cell_h - GRID_GAP_MARGIN - 40.0,
                cell_w - 2.0 * GRID_GAP_MARGIN,
                40.0,
            )
        }
        state::ViewMode::List => {
            let row_h = 24.0f32;
            let visible = ((h / row_h).floor() as usize).max(1);
            let start = scroll_start(count, visible);
            if row < start || row >= start + visible {
                return;
            }
            (x + 28.0, y + (row - start) as f32 * row_h - 1.0, w - 36.0, 26.0)
        }
        state::ViewMode::Details => {
            let visible = ((h - HEADER_H) / ROW_H).floor().max(0.0) as usize;
            let start = scroll_start(count, visible);
            if row < start || row >= start + visible {
                return;
            }
            (x + 30.0, y + HEADER_H + (row - start) as f32 * ROW_H + 1.0, 260.0, 26.0)
        }
    };
    let focus = remember(|| mutableStateOf(0usize));
    let field = remember(|| InputFieldState::new(state::rename_text(), focus, 3));
    if state::take_field_focus(state::Field::Rename) {
        field.focus();
        // Win11 风格：默认全选主名、保留扩展名，直接输入不会改掉文件类型。
        // 文件夹与点开头的文件没有「主名/后缀」之分，整体全选。
        let name = state::rename_text().get();
        let is_dir = state::peek(|m| {
            m.tab().row(row).map(|e| e.is_dir).unwrap_or(false)
        });
        let end = if is_dir || name.starts_with('.') {
            name.chars().count()
        } else {
            name.rfind('.')
                .map(|i| name[..i].chars().count())
                .unwrap_or_else(|| name.chars().count())
        };
        field.beginSelection(0);
        field.extendSelectionTo(end);
    }
    // 紧凑行内编辑不显示浮动标签，避免标签与正文挤在同一行重叠。
    InputField(field, String::new(), String::new(), rx, ry, rw, rh, false);
}

fn draw_list(x: f32, y: f32, w: f32, h: f32) {
    let c = currentColorScheme();
    let row_h = 24.0f32;
    let visible = ((h / row_h).floor() as usize).max(1);
    let count = state::row_count();
    let start = scroll_start(count, visible);
    let focus_path = state::peek(|m| m.tab().focus.clone());
    let selected = state::selected_paths();
    let preview = marquee_preview();
    for i in 0..visible.min(count.saturating_sub(start)) {
        let row = start + i;
        let Some(e) = state::row_entry(row) else { continue };
        let ry = y + i as f32 * row_h;
        let is_selected = selected.contains(&e.path) || preview.contains(&e.path);
        widgets::row_bg(x, ry, w, row_h, is_selected, false);
        if focus_path.as_deref() == Some(e.path.as_path()) {
            widgets::rect(x, ry, 3.0, row_h, c.primary);
        }
        icons::entry_icon(&e, x + 8.0, ry + 2.0, 18.0);
        widgets::text(e.display_name(), x + 32.0, ry + 5.0, 12.0, c.onSurface);
        let row_i = row;
        widgets::click(x, ry, w, row_h, move || row_click(row_i));
    }
}

/// 滚动条可滚范围（项数）：网格必须与 `grid_max_scroll` 一致，行列用 `count - visible`。
/// 否则滑块到顶/到底后滚轮还能继续滚，拖动与点击轨道却停住。
fn scrollbar_range(mode: state::ViewMode, count: usize, visible: usize, cols: usize) -> usize {
    match mode {
        state::ViewMode::LargeIcons | state::ViewMode::MediumIcons => grid_max_scroll(cols, visible, count),
        _ => count.saturating_sub(visible),
    }
}

/// 滚动条几何：`(轨道 y, 轨道高, 滑块高, 可滚动范围, 当前滚动)`。
/// 绘制与命中共用同一套算法，避免拖动条和视觉错位；内容不足一屏返回 None。
fn scrollbar_metrics(pane_w: f32, pane_y: f32, pane_h: f32) -> Option<(f32, f32, f32, usize, usize)> {
    let count = state::row_count();
    if count == 0 {
        return None;
    }
    let mode = state::view_mode();
    let (scroll, visible, range) = match mode {
        state::ViewMode::LargeIcons | state::ViewMode::MediumIcons => {
            let (cell_w, cell_h) = grid_cell_size(mode == state::ViewMode::MediumIcons);
            let cols = ((pane_w / cell_w).floor() as usize).max(1);
            let visible = cols * ((pane_h / cell_h).ceil() as usize).max(1);
            (grid_scroll_start(cols, visible, count), visible, scrollbar_range(mode, count, visible, cols))
        }
        state::ViewMode::List => {
            let visible = ((pane_h / ROW_H).floor() as usize).max(1);
            (SCROLL.with(|s| s.get()), visible, scrollbar_range(mode, count, visible, 1))
        }
        state::ViewMode::Details => {
            let visible = ((pane_h - HEADER_H) / ROW_H).floor().max(0.0) as usize;
            (SCROLL.with(|s| s.get()), visible, scrollbar_range(mode, count, visible, 1))
        }
    };
    if visible == 0 || range == 0 {
        return None;
    }
    let track_h = pane_h - 12.0;
    // 滑块占比 = 可见项 /（可见项 + 可滚上限），与 range 严格对应，
    // 保证滑块从顶拖到底正好覆盖 [0, range]，与滚轮上限一致。
    let thumb_h = (visible as f32 / (visible + range) as f32 * track_h).max(18.0).min(track_h);
    Some((pane_y + 6.0, track_h, thumb_h, range, scroll.min(range)))
}

/// 中间视图滚动条：细轨道 + 细滑块，内容不足一屏时不画。
fn draw_scrollbar(x: f32, y: f32, w: f32, h: f32) {
    let Some((track_y, track_h, thumb_h, range, scroll)) = scrollbar_metrics(w, y, h) else {
        return;
    };
    let active = super::hover::current() == super::hover::HoverTarget::Scrollbar(0);
    widgets::thin_scrollbar(x + w - 2.0, track_y, track_h, thumb_h, range, scroll, active);
}

/// 中间视图滚动条命中（全局坐标）：滑块/轨道交互复用 rustmp 控件层。
pub fn scrollbar_hit(
    x: f32,
    y: f32,
    pane_x: f32,
    pane_y: f32,
    pane_w: f32,
    pane_h: f32,
) -> Option<crate::ui::ScrollDrag> {
    let (track_y, track_h, thumb_h, range, scroll) = scrollbar_metrics(pane_w, pane_y, pane_h)?;
    let bar_right = pane_x + pane_w - 2.0;
    if x < bar_right - 9.0 || x > bar_right + 3.0 {
        return None;
    }
    rustmp::material3::scrollbar::scrollbarHit(y, track_y, track_h, thumb_h, range, scroll)
}

/// 拖动滚动条时设置滚动位置；与滚轮一样触发重组。
pub fn set_scroll_from_drag(value: usize) {
    let mode = state::view_mode();
    let value = if matches!(mode, state::ViewMode::LargeIcons | state::ViewMode::MediumIcons) {
        let cols = grid_cols(mode == state::ViewMode::MediumIcons);
        value / cols * cols
    } else {
        value
    };
    let changed = SCROLL.with(|s| {
        let changed = s.get() != value;
        s.set(value);
        changed
    });
    if changed {
        state::bump();
    }
}

/// 详情表头四列的 `(SortKey, 列序号, 标题)`，绘制与命中共用。
const HEADER_COLUMNS: [(SortKey, u8, &str); 4] = [
    (SortKey::Name, 0, "名称"),
    (SortKey::Modified, 1, "修改日期"),
    (SortKey::Type, 2, "类型"),
    (SortKey::Size, 3, "大小"),
];

/// 表头列矩形（详情视图局部坐标）：与 `draw()` 中的列宽严格一致。
fn header_rect(col: u8, x: f32, w: f32) -> (f32, f32) {
    match col {
        0 => (x + 36.0, w - 286.0),
        1 => (x + w - 250.0, 110.0),
        2 => (x + w - 140.0, 76.0),
        _ => (x + w - 64.0, 64.0),
    }
}

/// 表头列命中（全局坐标）；返回列序号。
pub fn header_column_hit(x: f32, y: f32, pane_x: f32, pane_y: f32, pane_w: f32) -> Option<u8> {
    if y < pane_y || y >= pane_y + HEADER_H {
        return None;
    }
    // 与绘制时 click 的注册顺序一致：后注册的列（靠右）优先命中重叠的 4px。
    HEADER_COLUMNS.iter().rev().find_map(|&(_, col, _)| {
        let (cx, cw) = header_rect(col, pane_x, pane_w);
        let hit_x = cx - 4.0;
        let hit_w = cw + 4.0;
        (x >= hit_x && x <= hit_x + hit_w).then_some(col)
    })
}

/// 详情表头列：当前排序列高亮并带升/降序箭头，悬停列浅底，点击 dispatch `SortBy`。
fn draw_header_cell(key: SortKey, col: u8, label: &str, cx: f32, cw: f32, y: f32) {
    let c = currentColorScheme();
    let sort = state::sort_spec();
    let active = sort.key == key;
    let hovered = super::hover::current() == super::hover::HoverTarget::Header(col);
    if hovered && !active {
        widgets::rect(cx - 4.0, y, cw + 4.0, HEADER_H - 1.0, c.surfaceContainerHigh);
    }
    widgets::text(label, cx, y + 8.0, 13.0, if active { c.onSurface } else { c.onSurfaceVariant });
    if active {
        widgets::text(
            if sort.asc { "▲" } else { "▼" },
            cx + text_width(label, 13.0) + 4.0,
            y + 8.0,
            11.0,
            c.primary,
        );
    }
    widgets::click(cx - 4.0, y, cw + 4.0, HEADER_H - 1.0, move || {
        dispatch(Intent::SortBy(key));
    });
}

pub fn draw(x: f32, y: f32, w: f32, h: f32) {
    match state::view_mode() {
        state::ViewMode::LargeIcons => {
            draw_grid(x, y, w, h, false);
            draw_scrollbar(x, y, w, h);
            return;
        }
        state::ViewMode::MediumIcons => {
            draw_grid(x, y, w, h, true);
            draw_scrollbar(x, y, w, h);
            return;
        }
        state::ViewMode::List => {
            draw_list(x, y, w, h);
            draw_scrollbar(x, y, w, h);
            return;
        }
        state::ViewMode::Details => {}
    }
    let c = currentColorScheme();
    let hover = super::hover::current();
    for &(key, col, label) in &HEADER_COLUMNS {
        let (cx, cw) = header_rect(col, x, w);
        draw_header_cell(key, col, label, cx, cw, y);
    }
    widgets::divider(x, y + HEADER_H - 1.0, w);

    let count = state::row_count();
    let visible = ((h - HEADER_H) / ROW_H).floor().max(0.0) as usize;
    let focus_path = state::peek(|m| m.tab().focus.clone());
    let focus_idx = (0..count).find(|&i| {
        state::row_entry(i).is_some_and(|e| focus_path.as_deref() == Some(e.path.as_path()))
    }).unwrap_or(0);
    let selected = state::selected_paths();
    let preview = marquee_preview();
    let mut scroll = scroll_start(count, visible);
    // 滚轮滚动时保持用户位置，只有键盘导航才跟随焦点。
    if state::focus_scroll() {
        if focus_idx < scroll {
            set_scroll(focus_idx);
        } else if focus_idx >= scroll + visible {
            set_scroll(focus_idx + 1 - visible);
        }
        scroll = scroll_start(count, visible);
    }

    for i in 0..visible.min(count.saturating_sub(scroll)) {
        let row = scroll + i;
        let Some(e) = state::row_entry(row) else { continue };
        let ry = y + HEADER_H + i as f32 * ROW_H;
        let is_selected = selected.contains(&e.path) || preview.contains(&e.path);
        let is_focus = focus_path.as_deref() == Some(e.path.as_path());
        let is_hover = hover == super::hover::HoverTarget::ListRow(row);
        widgets::row_bg(x, ry, w, ROW_H, is_selected, is_hover && !is_selected);
        if is_focus {
            widgets::rect(x, ry, 3.0, ROW_H, c.primary);
        }
        icons::entry_icon(&e, x + 8.0, ry + 4.0, 18.0);
        widgets::text(e.display_name(), x + 34.0, ry + 6.0, 13.0, c.onSurface);
        let mtime = format::format_mtime(e.mtime_ms);
        widgets::text(&mtime, x + w - 250.0, ry + 6.0, 12.0, c.onSurfaceVariant);
        let type_text = e.virtual_type.clone().unwrap_or_else(|| e.ext.to_uppercase());
        widgets::text(&type_text, x + w - 140.0, ry + 6.0, 12.0, c.onSurfaceVariant);
        let size = format::human_size(e.size, e.is_dir);
        widgets::text(&size, x + w - 64.0, ry + 6.0, 12.0, c.onSurfaceVariant);
        let row_i = row;
        widgets::click(x, ry, w, ROW_H, move || row_click(row_i));
    }
    draw_scrollbar(x, y, w, h);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_label_folds_long_name_into_lines_and_ellipsizes() {
        // 折成多行并按最大行数截断，末行以省略号收尾，每行宽度都不越界。
        let lines = wrap_label("abcdefghijklmnopqrst", 26.0, 11.0, 3);
        assert_eq!(lines.len(), 3);
        assert!(lines[2].ends_with('…'));
        assert_eq!(lines.concat().replace('…', ""), "abcdefgh");
        let long = wrap_label("易生标准营销单格式测试_20260815最终版", 40.0, 11.0, 3);
        assert_eq!(long.len(), 3);
        assert!(long[2].ends_with('…'));
        for line in lines.iter().chain(long.iter()) {
            assert!(text_width(line, 11.0) <= 40.0 + 0.01, "行宽越界: {line}");
        }
    }

    #[test]
    fn wrap_label_short_name_stays_single_line() {
        let lines = wrap_label("报告.pdf", 100.0, 11.0, 3);
        assert_eq!(lines, vec!["报告.pdf".to_string()]);
    }

    #[test]
    fn grid_cells_leave_blank_gap_for_marquee() {
        let (mw, mh) = grid_cell_size(true);
        let (lw, lh) = grid_cell_size(false);
        assert_eq!(mw, 110.0);
        assert_eq!(mh, 136.0);
        assert_eq!(lw, 130.0);
        assert_eq!(lh, 156.0);
        // 内容区宽度沿用旧值，新增尺寸全部转化为格间空白。
        assert_eq!(mw - 2.0 * GRID_GAP_MARGIN, 86.0);
        assert_eq!(lw - 2.0 * GRID_GAP_MARGIN, 106.0);
        assert_eq!(GRID_GAP_MARGIN * 2.0, 24.0);
    }

    #[test]
    fn grid_scroll_start_snaps_to_whole_row() {
        // cols=6, 可见 5 行(30 项), count=63 → 上限 (11-5)*6=36，滚到底时最后一行贴底。
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let (cols, visible, count) = (6, 30, 63);
        set_scroll(7);
        assert_eq!(grid_scroll_start(cols, visible, count), 6);
        set_scroll(25);
        assert_eq!(grid_scroll_start(cols, visible, count), 24);
        set_scroll(999);
        assert_eq!(grid_scroll_start(cols, visible, count), 36);
        set_scroll(0);
    }

    #[test]
    fn grid_item_hit_covers_only_icon_and_label() {
        let (cw, _) = grid_cell_size(true);
        let rects = grid_item_hit_rects(cw, "图片", true);
        assert_eq!(rects.len(), 2);
        let (ix, iy, iw, ih) = rects[0];
        let (tx, ty, tw, th) = rects[1];
        assert!(ix + iw / 2.0 >= ix && iy + ih / 2.0 >= iy);
        assert!(tx + tw / 2.0 >= tx && ty + th / 2.0 >= ty);
        // 图标上方留白与图标/文字之间的空隙都不是命中区。
        let blank_top = (ix + iw / 2.0, iy - 4.0);
        let blank_mid = (ix + iw / 2.0, iy + ih + (ty - iy - ih) / 2.0);
        for rect in &rects {
            for (px, py) in [blank_top, blank_mid] {
                assert!(px < rect.0 || px > rect.0 + rect.2 || py < rect.1 || py > rect.1 + rect.3);
            }
        }
    }

    #[test]
    fn header_column_hit_covers_four_columns() {
        let (px, py, pw) = (220.0, 126.0, 700.0);
        let cy = py + HEADER_H / 2.0;
        for &(_, col, _) in &HEADER_COLUMNS {
            let (cx, cw) = header_rect(col, px, pw);
            let mut hit_x = cx - 4.0;
            if col == 0 {
                hit_x = cx + cw * 0.5;
            }
            assert_eq!(header_column_hit(hit_x, cy, px, py, pw), Some(col), "列 {col}");
        }
        assert_eq!(header_column_hit(px, py + HEADER_H + 2.0, px, py, pw), None);
    }

    #[test]
    fn grid_scrollbar_range_matches_scroll_limit() {
        // 网格滚动条可滚范围必须等于 grid_scroll_start 上限（最后一行贴底），
        // 否则内容到底时滑块还没到底，或滑块到底后滚轮还能继续滚。
        let cols = 5;
        let count = 63;
        let visible = cols * 5; // 25 项 / 5 行
        let max_start = grid_max_scroll(cols, visible, count);
        assert_eq!(max_start, 40); // ceil(63/5)=13 行 - 5 行 = 8 行 = 40 项
        assert_eq!(
            scrollbar_range(state::ViewMode::LargeIcons, count, visible, cols),
            max_start,
        );
        SCROLL.with(|s| s.set(999));
        assert_eq!(grid_scroll_start(cols, visible, count), max_start);
        // 滚到底时最后一项可见（最后一行贴底），没有更多文件。
        assert!(max_start + visible >= count);
        SCROLL.with(|s| s.set(0));
        // 行列视图仍用 count - visible。
        assert_eq!(scrollbar_range(state::ViewMode::Details, count, 20, 1), 43);
        assert_eq!(scrollbar_range(state::ViewMode::List, count, 20, 1), 43);
    }
}
