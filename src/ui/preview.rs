//! 预览窗格：rustmp 版直接绘制文本信息与压缩包目录，包内条目可点选并 Ctrl+C 复制。

use rustmp::material3::prelude::currentColorScheme;
use rustmp::runtime::prelude::measureText;
use rustmp::runtime::runtime::interaction::InteractionKey;

use crate::fs::archive::ArchiveNode;
use crate::fs::format;
use crate::mvi::{Intent, dispatch};
use crate::state;

use super::{widgets, focus};

const ARCHIVE_TREE_TOP: f32 = 128.0;
const ARCHIVE_ROW_H: f32 = 20.0;
const ARCHIVE_MAX_ROWS: usize = 200;
const TEXT_SIZE: f32 = 11.0;
const TEXT_LINE_H: f32 = 16.0;

/// 折行后的一行：`text` 是可见文本，`start..end` 是它在**原文**里的字节区间。
/// 选区存原文偏移，窗口宽度变化导致重新折行时也不会错位。
#[derive(Clone, Debug)]
pub struct TextLine {
    pub text: String,
    pub start: usize,
    pub end: usize,
}

/// 把整段文本按像素宽度折成多行，保留原换行与空行（不省略、不限制行数）。
/// 同时记录每行对应的原文字节区间，供鼠标拖选与复制用。
pub fn layout_text(text: &str, max_width: f32) -> Vec<TextLine> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut base = 0usize;
    while base < bytes.len() {
        // 一个原始段落：到 \n 为止；\r\n 的 \r 不进入行文本。
        let nl = text[base..].find('\n').map(|p| base + p).unwrap_or(bytes.len());
        let mut para_end = nl;
        if para_end > base && bytes[para_end - 1] == b'\r' {
            para_end -= 1;
        }
        let para = &text[base..para_end];
        if para.is_empty() {
            out.push(TextLine { text: String::new(), start: base, end: base });
        } else {
            // 用宿主真实字体度量折行：offsets[i] 是第 i 个字符左边缘，
            // offsets[n] 是行尾 x。估算字宽在长行上累积会偏窄，导致末尾字符露在
            // 选中底色之外，这里和绘制走同一套度量从根上对齐。
            let m = measureText(para, TEXT_SIZE);
            let mut seg_byte = 0usize;
            let mut seg_char = 0usize;
            for (char_idx, (byte_idx, _)) in para.char_indices().enumerate() {
                let w_end = m.offsets.get(char_idx + 1).copied().unwrap_or(m.width);
                let w_start = m.offsets.get(seg_char).copied().unwrap_or(0.0);
                if char_idx > seg_char && w_end - w_start > max_width {
                    out.push(TextLine {
                        text: para[seg_byte..byte_idx].to_string(),
                        start: base + seg_byte,
                        end: base + byte_idx,
                    });
                    seg_byte = byte_idx;
                    seg_char = char_idx;
                }
            }
            out.push(TextLine {
                text: para[seg_byte..].to_string(),
                start: base + seg_byte,
                end: para_end,
            });
        }
        base = if nl < bytes.len() { nl + 1 } else { bytes.len() };
    }
    out
}

/// 与绘制完全一致的文本像素宽度：取真实度量末尾字符边界，而不是估算值。
fn measured_width(s: &str) -> f32 {
    let m = measureText(s, TEXT_SIZE);
    m.offsets.last().copied().unwrap_or(m.width)
}

/// 只要可见文本的折行结果（滚动条 / 行数计算用）。
pub fn wrap_text_lines(text: &str, max_width: f32) -> Vec<String> {
    layout_text(text, max_width).into_iter().map(|l| l.text).collect()
}

/// 文本预览区起点的 y（meta 信息之后），绘制与滚轮共用，避免两处算错。
fn text_area_top(y: f32, w: f32) -> f32 {
    let Some(meta) = state::preview_meta() else { return y + 40.0 };
    let name = meta.path.file_name().map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name_size = 15.0f32;
    let name_lh = name_size * 1.45;
    let name_lines = super::list::wrap_label(&name, (w - 86.0).max(40.0), name_size, 3);
    let mut line = y + 40.0;
    line += (name_lines.len() as f32 * name_lh + 4.0).max(30.0);
    line += 26.0 + 30.0;
    line
}

/// 文本区内的可视行数（绘制、命中、滚动条共用）。
fn text_visible_rows(pane_y: f32, pane_h: f32, w: f32) -> usize {
    let top = text_area_top(pane_y, w);
    let avail = (pane_y + pane_h - 12.0 - top).max(0.0);
    (avail / TEXT_LINE_H).floor().max(1.0) as usize
}

/// 把预览文本区内一点换算为原文字节偏移。
/// `drag=true` 时把区域外的点夹到首/尾行，供拖选使用；`drag=false` 时严格命中文本区。
pub fn text_offset_at(
    px: f32, py: f32, pane_x: f32, pane_y: f32, w: f32, h: f32, drag: bool,
) -> Option<usize> {
    let meta = state::preview_meta()?;
    let text = meta.text.as_ref()?;
    let top = text_area_top(pane_y, w);
    let bottom = pane_y + h - 12.0;
    let left = pane_x + 14.0;
    let right = pane_x + w - 14.0;
    if !drag && (px < left || px > right || py < top || py >= bottom) {
        return None;
    }
    let lines = state::preview_text_layout(&meta.path, text, (w - 28.0).max(40.0));
    if lines.is_empty() {
        return Some(0);
    }
    let scroll = state::preview_text_scroll(&meta.path);
    let visible = text_visible_rows(pane_y, h, w);
    let row = if py < top {
        0
    } else if py >= bottom {
        visible.saturating_sub(1)
    } else {
        ((py - top) / TEXT_LINE_H).floor().max(0.0) as usize
    };
    let line = &lines[(scroll + row).min(lines.len() - 1)];
    let target_x = (px - left).max(0.0);
    // 真实度量下取离落点最近的字符边界，避免拖选终点与高亮错位。
    let m = measureText(&line.text, TEXT_SIZE);
    let mut best_char = m.offsets.len().saturating_sub(1);
    for ci in 0..m.offsets.len().saturating_sub(1) {
        let mid = (m.offsets[ci] + m.offsets[ci + 1]) * 0.5;
        if mid > target_x {
            best_char = ci;
            break;
        }
    }
    let boff = line.text.char_indices().nth(best_char)
        .map(|(b, _)| b)
        .unwrap_or(line.text.len());
    Some(line.start + boff)
}

/// 开始文本拖选：落点同时作为锚点与当前端。认领焦点，让 Ctrl+C 优先复制文本。
pub fn begin_text_selection(offset: usize) {
    let Some(meta) = state::preview_meta() else { return };
    if meta.text.is_none() {
        return;
    }
    state::set_preview_text_selection(&meta.path, Some((offset, offset)));
    claim_text();
}

/// 拖选过程中更新当前端；锚点保持不变。
pub fn update_text_selection(offset: usize) {
    let Some(meta) = state::preview_meta() else { return };
    if meta.text.is_none() {
        return;
    }
    if let Some((anchor, _)) = state::preview_text_selection(&meta.path) {
        state::set_preview_text_selection(&meta.path, Some((anchor, offset)));
    }
}

/// 文本预览焦点：复制 / 全选 / Esc 清除选区。
fn preview_text_key(key: &InteractionKey) -> bool {
    let Some(meta) = state::preview_meta() else { return false };
    let Some(text) = meta.text.as_ref() else { return false };
    match key {
        InteractionKey::Copy | InteractionKey::Cut => {
            let Some((s, e)) = state::preview_text_selection_range(&meta.path) else {
                return false;
            };
            if s >= e {
                return false;
            }
            // 偏移由拖选换算保证落在字符边界，这里再兜底一次避免 panic 跨进框架。
            let end = if text.is_char_boundary(e) {
                e
            } else {
                let mut n = e;
                while n > s && !text.is_char_boundary(n) {
                    n -= 1;
                }
                n
            };
            if s >= end {
                return false;
            }
            dispatch(Intent::CopyText(text[s..end].to_string()));
            true
        }
        InteractionKey::SelectAll => {
            state::set_preview_text_selection(&meta.path, Some((0, text.len())));
            true
        }
        InteractionKey::Escape => {
            state::set_preview_text_selection(&meta.path, None);
            true
        }
        _ => false,
    }
}

pub fn claim_text() {
    focus::claim(focus::PREVIEW_TEXT, focus::FocusKind::Other, preview_text_key);
}

/// 预览滚动条几何：轨道所在区域 + `(total, visible, scroll)`。
struct Bar {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    total: usize,
    visible: usize,
    scroll: usize,
}

impl Bar {
    /// 滑块几何 `(track_y, track_h, thumb_h, range, scroll)`；内容不足一屏返回 None。
    fn metrics(&self) -> Option<(f32, f32, f32, usize, usize)> {
        if self.total <= self.visible || self.visible == 0 {
            return None;
        }
        let track_h = self.h - 12.0;
        let thumb_h = (self.visible as f32 / self.total as f32 * track_h).max(18.0);
        let range = self.total - self.visible;
        Some((self.y + 6.0, track_h, thumb_h, range, self.scroll.min(range)))
    }

    fn draw(&self, pane_x: f32) {
        let Some((track_y, track_h, thumb_h, range, scroll)) = self.metrics() else {
            return;
        };
        // 离窗口右边缘留 14px：贴边会被 WM 的边缘缩放热区抢走，滚动条拖不动。
        let active = super::hover::current() == super::hover::HoverTarget::Scrollbar(2);
        widgets::thin_scrollbar(
            pane_x + self.x + self.w - 14.0,
            track_y, track_h, thumb_h, range, scroll, active,
        );
    }

    fn hit(&self, px: f32, py: f32) -> Option<crate::ui::ScrollDrag> {
        let (track_y, track_h, thumb_h, range, scroll) = self.metrics()?;
        let bar_right = self.x + self.w - 14.0;
        if px < bar_right - 9.0 || px > bar_right + 3.0 {
            return None;
        }
        rustmp::material3::scrollbar::scrollbarHit(py, track_y, track_h, thumb_h, range, scroll)
    }
}

/// 当前预览的文本滚动条几何（有文本且内容超出时返回）。
fn text_bar(y: f32, h: f32, w: f32) -> Option<Bar> {
    let meta = state::preview_meta()?;
    let text = meta.text.as_ref()?;
    let top = text_area_top(y, w);
    let avail = (y + h - 12.0 - top).max(0.0);
    let visible = (avail / TEXT_LINE_H).floor().max(1.0) as usize;
    let lines = state::preview_text_layout(&meta.path, text, (w - 28.0).max(40.0));
    Some(Bar {
        x: 0.0, y: top, w, h: avail,
        total: lines.len(), visible,
        scroll: state::preview_text_scroll(&meta.path),
    })
}

/// 当前预览的压缩包树滚动条几何（内容超出时返回）。
fn archive_bar(y: f32, h: f32, w: f32) -> Option<Bar> {
    let archive = state::archive_preview()?;
    if archive.error.is_some() {
        return None;
    }
    let tree_top = y + ARCHIVE_TREE_TOP;
    let max_rows = ((y + h - tree_top - 8.0) / ARCHIVE_ROW_H).floor().max(1.0) as usize;
    Some(Bar {
        x: 0.0, y: tree_top, w, h: max_rows as f32 * ARCHIVE_ROW_H,
        total: archive_rows(&archive).len(), visible: max_rows,
        scroll: state::archive_scroll(),
    })
}

/// 预览区滚动条命中（局部坐标）：滑块/轨道交互复用 rustmp 控件层。
pub fn scrollbar_hit(
    x: f32,
    y: f32,
    pane_x: f32,
    pane_y: f32,
    w: f32,
    h: f32,
) -> Option<crate::ui::ScrollDrag> {
    text_bar(pane_y, h, w)
        .or_else(|| archive_bar(pane_y, h, w))
        .and_then(|bar| bar.hit(x - pane_x, y))
}

/// 预览区滚轮：按当前预览（文本 / 压缩包树）滚动。返回是否消费。
pub fn scroll_preview(dy: f32, y: f32, h: f32, w: f32) -> bool {
    if let Some(meta) = state::preview_meta() {
        if let Some(text) = &meta.text {
            if let Some(bar) = text_bar(y, h, w) {
                let lines = state::preview_text_layout(&meta.path, text, (w - 28.0).max(40.0));
                let max_scroll = lines.len().saturating_sub(bar.visible);
                let delta = (dy / TEXT_LINE_H).round() as i32;
                state::scroll_preview_text_by_rows(&meta.path, delta, max_scroll);
                return true;
            }
        }
    }
    if state::archive_preview().is_some() {
        state::scroll_archive_by_rows((dy / ARCHIVE_ROW_H).round() as i32);
        return true;
    }
    false
}

/// 拖动预览滚动条：把换算后的行号写回当前预览滚动状态。
pub fn set_scroll_from_drag(row: usize, y: f32, h: f32, w: f32) {
    if let Some(meta) = state::preview_meta() {
        if let Some(text) = &meta.text {
            let lines = state::preview_text_layout(&meta.path, text, (w - 28.0).max(40.0));
            if let Some(bar) = text_bar(y, h, w) {
                let max_scroll = lines.len().saturating_sub(bar.visible);
                state::set_preview_text_scroll(&meta.path, row, max_scroll);
                return;
            }
        }
    }
    if let Some(archive) = state::archive_preview() {
        let max_scroll = archive_rows(&archive).len().saturating_sub(
            ((y + h - (y + ARCHIVE_TREE_TOP) - 8.0) / ARCHIVE_ROW_H).floor().max(1.0) as usize,
        );
        state::set_archive_scroll(row.min(max_scroll));
        state::bump();
    }
}

fn flatten_visible(
    archive: &std::path::Path,
    nodes: &[ArchiveNode],
    prefix: &str,
    depth: usize,
    max: usize,
    out: &mut Vec<(String, bool, u64, usize)>,
) {
    for n in nodes {
        if out.len() >= max {
            return;
        }
        let key = if prefix.is_empty() { n.name.clone() } else { format!("{prefix}/{}", n.name) };
        let expanded = state::archive_node_expanded(archive, &key);
        out.push((key.clone(), n.is_dir, n.size, depth));
        if n.is_dir && expanded {
            flatten_visible(archive, &n.children, &key, depth + 1, max, out);
        }
    }
}

fn archive_rows(archive: &crate::fs::archive::ArchivePreview) -> Vec<(String, bool, u64, usize)> {
    let mut rows = Vec::new();
    flatten_visible(&archive.path, &archive.nodes, "", 0, ARCHIVE_MAX_ROWS, &mut rows);
    if rows.len() >= ARCHIVE_MAX_ROWS {
        rows.push((String::new(), false, 0, 0));
    }
    rows
}

fn archive_tree_key(key: &InteractionKey) -> bool {
    match key {
        InteractionKey::Copy => {
            if let Some((archive, entries)) = state::preview_archive_selection() {
                dispatch(Intent::CopyArchiveSelection { archive, entries });
            }
            true
        }
        InteractionKey::Escape => {
            if let Some(a) = state::archive_preview() {
                state::clear_archive_selection(Some(&a.path));
                true
            } else {
                false
            }
        }
        _ => false,
    }
}

fn claim_tree() {
    focus::claim(focus::ARCHIVE_TREE, focus::FocusKind::Tree, archive_tree_key);
}

pub fn draw_pane(x: f32, y: f32, w: f32, h: f32) {
    let c = currentColorScheme();
    widgets::rect(x, y, w, h, c.surfaceVariant);
    widgets::text(&crate::i18n::t("预览"), x + 14.0, y + 12.0, 14.0, c.onSurfaceVariant);

    let archive_preview = state::archive_preview();
    if let Some(meta) = state::preview_meta() {
        // 图片文件优先显示真实预览，与截图右侧窗格一致。
        if let Some(image) = &meta.image {
            if super::image::draw_fit(image, x + 12.0, y + 40.0, w - 24.0, h - 52.0) {
                return;
            }
        }
        // 压缩包预览由下方的树接管，避免大图标/副标题与树标题抢同一片区域。
        if archive_preview.is_some() {
            let name = meta.path.file_name().map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            // 压缩包树标题/按钮固定在 y+92，文件名最多两行，避免压到它们。
            let name_size = 15.0f32;
            let name_lh = name_size * 1.45;
            let name_lines = super::list::wrap_label(&name, (w - 28.0).max(40.0), name_size, 2);
            for (i, l) in name_lines.iter().enumerate() {
                widgets::text(l, x + 14.0, y + 40.0 + i as f32 * name_lh, name_size, c.onSurface);
            }
            let type_y = y + 40.0 + name_lines.len() as f32 * name_lh;
            widgets::text(&meta.type_name, x + 14.0, type_y, 12.0, c.onSurfaceVariant);
            let _ = &meta.size_text;
        } else {
        let mut line = y + 40.0;
        // 大图标 + 文件名，贴近资源管理器右侧预览窗格。
        super::icons::entry_icon_for_path(&meta.path, meta.kind == crate::fs::entry::Glyph::Folder,
            x + 14.0, line, 48.0);
        let name = meta.path.file_name().map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        // 文件名折成多行：宽受预览面板约束，行高按字号 1.45 倍留间距。
        let name_size = 15.0f32;
        let name_lh = name_size * 1.45;
        let name_lines = super::list::wrap_label(&name, (w - 86.0).max(40.0), name_size, 3);
        for (i, l) in name_lines.iter().enumerate() {
            widgets::text(l, x + 72.0, line + 4.0 + i as f32 * name_lh, name_size, c.onSurface);
        }
        // 副标题/时间从文件名末行下方开始，至少保留单行时的间距。
        line += (name_lines.len() as f32 * name_lh + 4.0).max(30.0);
        let sub = if meta.size_text.is_empty() {
            meta.type_name.clone()
        } else {
            format!("{} · {}", meta.type_name, meta.size_text)
        };
        widgets::text(&sub, x + 72.0, line, 12.0, c.onSurfaceVariant);
        line += 26.0;
        widgets::text(&format::format_mtime_full(meta.mtime),
            x + 72.0, line, 12.0, c.onSurfaceVariant);
        line += 30.0;
        if let Some(text) = &meta.text {
            // 整段文本按面板宽度折行，按滚轮偏移显示可见行；选区按原文字节区间画底色。
            let lines = state::preview_text_layout(&meta.path, text, (w - 28.0).max(40.0));
            let visible = text_visible_rows(y, h, w);
            let scroll = state::preview_text_scroll(&meta.path)
                .min(lines.len().saturating_sub(visible));
            let sel = state::preview_text_selection_range(&meta.path);
            for part in lines.iter().skip(scroll).take(visible) {
                if let Some((s, e)) = sel {
                    let a = s.max(part.start);
                    let b = e.min(part.end);
                    if a < b {
                        let head = part.text.get(..a - part.start).unwrap_or("");
                        let tail = part.text.get(..b - part.start).unwrap_or("");
                        let x0 = x + 14.0 + measured_width(head);
                        let x1 = x + 14.0 + measured_width(tail);
                        widgets::rect(x0, line, (x1 - x0).max(1.0), TEXT_LINE_H - 2.0,
                            c.primaryContainer);
                    }
                }
                widgets::text(&part.text, x + 14.0, line, TEXT_SIZE, c.onSurfaceVariant);
                line += TEXT_LINE_H;
            }
            // 文本超出面板时显示细滚动条。
            if let Some(bar) = text_bar(y, h, w) { bar.draw(x); }
        }
        }
    }

    let Some(archive) = archive_preview else { return };
    if let Some(err) = &archive.error {
        widgets::text(&crate::i18n::t(err), x + 14.0, y + 98.0, 12.0, c.onSurfaceVariant);
        return;
    }
    let title = format!(
        "{} · {} · {}",
        crate::i18n::t("压缩包内容"),
        archive.count,
        format::human_size(archive.total, false)
    );
    widgets::text(&title, x + 14.0, y + 98.0, 12.0, c.onSurfaceVariant);

    let entries = state::archive_selected_nodes(&archive.path);
    let count = entries.len();
    if count > 0 {
        let copy_label = format!("{} ({count})", crate::i18n::t("复制"));
        let copy_to_label = format!("{} ({count})", crate::i18n::t("复制到…"));
        let copy_entries = entries.clone();
        let copy_to_entries = entries.clone();
        let copy_archive = archive.path.clone();
        let copy_to_archive = archive.path.clone();
        widgets::button(x + w - 216.0, y + 92.0, 92.0, 24.0, &copy_label, false, true, move || {
            dispatch(Intent::CopyArchiveSelection {
                archive: copy_archive.clone(),
                entries: copy_entries.clone(),
            });
        });
        widgets::button(x + w - 108.0, y + 92.0, 100.0, 24.0, &copy_to_label, false, true, move || {
            dispatch(Intent::CopyArchiveSelectionTo {
                archive: copy_to_archive.clone(),
                entries: copy_to_entries.clone(),
            });
        });
    }

    let rows = archive_rows(&archive);
    let visible: Vec<(String, bool)> = rows.iter().map(|(k, d, _, _)| (k.clone(), *d)).collect();
    let tree_top = y + ARCHIVE_TREE_TOP;
    let max_rows = ((y + h - tree_top - 8.0) / ARCHIVE_ROW_H).floor().max(1.0) as usize;
    let scroll = state::archive_scroll().min(rows.len().saturating_sub(max_rows));
    for (i, (key, is_dir, size, depth)) in rows.iter().enumerate().skip(scroll).take(max_rows) {
        let ry = tree_top + (i - scroll) as f32 * ARCHIVE_ROW_H;
        if key.is_empty() {
            let msg = if archive.truncated { "仅显示前 20000 项" } else { "仅显示前 200 项" };
            widgets::text(&crate::i18n::t(msg), x + 14.0, ry + 3.0, 11.0, c.onSurfaceVariant);
            continue;
        }
        let selected = state::archive_node_selected(&archive.path, key);
        if selected {
            widgets::rrect(x + 8.0, ry, w - 16.0, 19.0, 4.0, c.primaryContainer);
        }
        let indent = 10.0 + *depth as f32 * 14.0;
        if *is_dir {
            let arrow = if state::archive_node_expanded(&archive.path, key) { "⌄" } else { "›" };
            widgets::text(arrow, x + indent, ry + 2.0, 12.0, c.onSurfaceVariant);
        }
        let icon = if *is_dir { super::icons::FOLDER } else { super::icons::FILE };
        widgets::text(icon, x + indent + 16.0, ry + 2.0, 12.0, c.onSurfaceVariant);
        widgets::text(key.rsplit('/').next().unwrap_or(key), x + indent + 34.0, ry + 3.0, 12.0, c.onSurface);
        if !*is_dir {
            let size_text = format::human_size(*size, false);
            widgets::text(&size_text, x + w - 78.0, ry + 3.0, 11.0, c.onSurfaceVariant);
        }
        let path = archive.path.clone();
        let row_key = key.clone();
        let row_dir = *is_dir;
        let vis = visible.clone();
        widgets::click(x + 8.0, ry, w - 16.0, ARCHIVE_ROW_H, move || {
            claim_tree();
            let (ctrl, shift) = state::mods();
            if shift {
                state::archive_select_range(&path, &vis, &row_key);
            } else if ctrl {
                state::archive_toggle_selected(&path, &row_key, row_dir);
            } else {
                state::archive_select_only(&path, &row_key, row_dir);
                if row_dir {
                    state::toggle_archive_node(&path, row_key.clone());
                }
            }
        });
    }
    // 压缩包树内容超出可视行时显示细滚动条。
    if let Some(bar) = archive_bar(y, h, w) { bar.draw(x); }
}

/// 预览树区右键：命中行则选中并弹出「复制 / 复制到…」。返回是否已消费。
pub fn archive_context(pane_y: f32, pane_h: f32) -> bool {
    let Some(archive) = state::archive_preview() else { return false };
    if archive.error.is_some() {
        return false;
    }
    let tree_top = pane_y + ARCHIVE_TREE_TOP;
    let max_rows = ((pane_y + pane_h - tree_top - 8.0) / ARCHIVE_ROW_H).floor().max(1.0) as usize;
    let (_, py) = state::last_pointer();
    if py < tree_top || py >= tree_top + max_rows as f32 * ARCHIVE_ROW_H {
        return false;
    }
    let rows = archive_rows(&archive);
    let scroll = state::archive_scroll().min(rows.len().saturating_sub(max_rows));
    let idx = scroll + ((py - tree_top) / ARCHIVE_ROW_H) as usize;
    let Some((key, is_dir, _, _)) = rows.get(idx) else { return false };
    if key.is_empty() {
        return false;
    }
    claim_tree();
    if !state::archive_node_selected(&archive.path, key) {
        state::archive_select_only(&archive.path, key, *is_dir);
    }
    let path = archive.path.clone();
    super::menu::open_at(state::last_pointer(), vec![vec![
        super::menu::MItem::new(&crate::i18n::t("复制"), super::menu::MenuAction::CopyArchive(path.clone())),
        super::menu::MItem::new(&crate::i18n::t("复制到…"), super::menu::MenuAction::CopyArchiveTo(path)),
    ]]);
    true
}

/// 文本预览区右键：有选区时弹出「复制」。返回是否消费。
pub fn text_context(pane_x: f32, pane_y: f32, w: f32, h: f32) -> bool {
    let Some(meta) = state::preview_meta() else { return false };
    let Some(text) = meta.text.as_ref() else { return false };
    let top = text_area_top(pane_y, w);
    let bottom = pane_y + h - 12.0;
    let left = pane_x + 14.0;
    let right = pane_x + w - 14.0;
    let (px, py) = state::last_pointer();
    if px < left || px > right || py < top || py >= bottom {
        return false;
    }
    let Some((s, e)) = state::preview_text_selection_range(&meta.path) else {
        return false;
    };
    if s >= e || !text.is_char_boundary(s) || !text.is_char_boundary(e) {
        return false;
    }
    claim_text();
    let selected = text[s..e].to_string();
    super::menu::open_at((px, py), vec![vec![
        super::menu::MItem::new(
            &crate::i18n::t("复制"),
            super::menu::MenuAction::CopyText(selected),
        ),
    ]]);
    true
}

/// 快速查看：纯文本占位，避免依赖旧 Overlay 与图片缓存。
pub fn quick_look() {
    let Some(path) = state::quick_look_path() else { return };
    let c = currentColorScheme();
    let (vw, vh) = state::viewport();
    widgets::rect(0.0, 0.0, vw, vh, [0.0, 0.0, 0.0, 0.55]);
    let w = (vw - 160.0).max(320.0);
    let h = (vh - 160.0).max(240.0);
    let x = (vw - w) / 2.0;
    let y = (vh - h) / 2.0;
    widgets::rrect(x, y, w, h, 12.0, c.surfaceContainerLowest);
    let is_image = matches!(
        path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "ico" | "webp" | "tif" | "tiff" | "svg" | "svgz"
    );
    if !(is_image && super::image::draw_fit(&path, x + 24.0, y + 52.0, w - 48.0, h - 108.0)) {
        widgets::text(&path.to_string_lossy(), x + 24.0, y + 22.0, 16.0, c.onSurface);
    }
    widgets::button(x + w - 108.0, y + h - 54.0, 84.0, 34.0, &crate::i18n::t("关闭"), false, true,
        || dispatch(Intent::QuickLook));
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_text_lines_folds_long_lines_and_keeps_breaks() {
        let lines = wrap_text_lines("abc\ndefghij\n\n结尾", 30.0);
        assert_eq!(lines[0], "abc");
        assert!(lines.len() > 4);
        assert_eq!(lines[3], "");
        assert_eq!(lines.last().unwrap(), "结尾");
        for line in &lines {
            assert!(measured_width(line) <= 30.0 + 0.01, "越界: {line}");
        }
    }

    #[test]
    fn layout_text_tracks_exact_original_byte_ranges() {
        let text = "abc中文\ndefghij";
        let lines = layout_text(text, 40.0);
        assert!(lines.len() >= 4);
        for line in &lines {
            assert_eq!(&text[line.start..line.end], line.text, "区间与可见文本不一致");
        }
        assert_eq!(lines[0].start, 0);
        assert_eq!(lines.last().unwrap().end, text.len());
    }
}
