//! 悬停目标：指针移动时计算一次，仅目标变化时触发重组，绘制期直接读快照。
//!
//! 命中判定复用各面板已有的几何函数，避免 hover 高亮与点击命中错位；
//! 悬停态属于视图侧缓存，不进 Model。

use std::cell::Cell;

use crate::state::{self, MainLazy};

use super::{list, preview, shell};

/// 当前悬停的 UI 元素；变体携带索引以区分同一类内的不同目标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoverTarget {
    None,
    /// 滚动条：0=列表，1=侧栏，2=预览。
    Scrollbar(u8),
    /// 地址栏导航按钮：0=后退，1=前进，2=向上，3=刷新，4=主页，5=此电脑。
    NavButton(u8),
    /// 侧栏树可见行序号（已减滚动偏移）。
    TreeRow(usize),
    /// 详情表头列：0=名称，1=修改日期，2=类型，3=大小。
    Header(u8),
    /// 文件列表绝对行号。
    ListRow(usize),
}

static HOVER: MainLazy<Cell<HoverTarget>> = MainLazy::new(|| Cell::new(HoverTarget::None));

pub fn current() -> HoverTarget {
    HOVER.with(|h| h.get())
}

pub fn clear() {
    if current() != HoverTarget::None {
        HOVER.with(|h| h.set(HoverTarget::None));
        state::bump();
    }
}

/// 指针移动时更新悬停目标；仅在目标变化时触发一次重组。
pub fn update(x: f32, y: f32) {
    let target = hit(x, y);
    let changed = HOVER.with(|h| {
        let changed = h.get() != target;
        h.set(target);
        changed
    });
    if changed {
        state::bump();
    }
}

/// 由指针坐标解析悬停目标；优先级与事件命中一致（滚动条 > 命令栏 > 树 > 表头 > 行）。
pub fn hit(x: f32, y: f32) -> HoverTarget {
    let (vw, vh) = state::viewport();
    let list_left = shell::sidebar_width(vw);
    let list_top = 40.0 + 46.0 + 40.0
        + if state::error_text().is_some() { 26.0 } else { 0.0 };
    let preview_w = if state::peek(|m| m.show_preview) {
        shell::preview_width(vw)
    } else {
        0.0
    };
    let list_w = (vw - list_left - preview_w).max(200.0);
    let list_h = (vh - list_top - 26.0).max(0.0);
    let (side_y, side_h) = shell::sidebar_pane(vh);

    if list::scrollbar_hit(x, y, list_left, list_top, list_w, list_h).is_some() {
        return HoverTarget::Scrollbar(0);
    }
    if shell::sidebar_scrollbar_hit(x, y, list_left, side_y, side_h).is_some() {
        return HoverTarget::Scrollbar(1);
    }
    if preview_w > 0.0 {
        let pane_y = 40.0 + 46.0 + 40.0;
        let pane_h = (vh - pane_y - 26.0).max(0.0);
        if preview::scrollbar_hit(x, y, vw - preview_w, pane_y, preview_w, pane_h).is_some() {
            return HoverTarget::Scrollbar(2);
        }
    }
    // 命令栏按钮的悬停由框架 `Modifier.hoverable` 自登记，不在此坐标表判定。
    // 地址栏导航按钮行：y ∈ [TITLE_H, +ADDR_H]，x ∈ [6, 186]（含主页/此电脑跳转）。
    let addr_y = 40.0;
    if y >= addr_y && y < addr_y + 40.0 && x >= 6.0 && x < 186.0 {
        return HoverTarget::NavButton(((x - 6.0) / 30.0) as u8);
    }
    if let Some(row) = shell::sidebar_row_hit(x, y, list_left, side_y, side_h) {
        return HoverTarget::TreeRow(row);
    }
    if state::view_mode() == state::ViewMode::Details
        && x >= list_left
        && x < list_left + list_w
        && y >= list_top
        && y < list_top + list::HEADER_H
    {
        if let Some(col) = list::header_column_hit(x, y, list_left, list_top, list_w) {
            return HoverTarget::Header(col);
        }
    }
    if x >= list_left && x < list_left + list_w && y >= list_top && y < vh - 26.0 {
        if state::view_mode() == state::ViewMode::Details {
            if let Some(row) = list::row_at(x, y, list_left, list_top, list_w) {
                return HoverTarget::ListRow(row);
            }
        }
    }
    HoverTarget::None
}
