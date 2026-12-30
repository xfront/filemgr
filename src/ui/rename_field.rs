//! 就地改名多行输入框：字号与所在视图一致（不放大），长名字按框宽贪心折行、每行居中。
//!
//! 复用 `InputFieldState` 的键盘、选择、剪贴板与焦点逻辑；指针点击 / 拖拽先换算到
//! 「折行 + 居中」后的行内字符下标，再交给状态对象。Enter 提交、Esc 取消由
//! `ui::input` 的全局快捷键处理，文件名本身不允许含换行符，多行只是自动折行显示。

use rustmp::material3::prelude::{InputFieldState, currentColorScheme};
use rustmp::runtime::prelude::{currentComposer, measureText};
use rustmp::runtime::runtime::{PointerInputEvent, PointerPhase};

use super::widgets;

const PAD_X: f32 = 6.0;
const PAD_Y: f32 = 2.0;

/// 折行后的一行：`start` 为原文字符下标起点，`x/y` 为相对文本可用区左上角的坐标。
#[derive(Clone, Debug, PartialEq)]
pub struct WrapLine {
    pub start: usize,
    pub text: String,
    pub x: f32,
    pub y: f32,
}

/// 按 `max_width` 贪心折行（逐字符，不拆词），每行水平居中。使用真实字体度量，
/// 与光标 / 选择定位共用同一套 `offsets`，避免错位。
pub fn wrap_lines(text: &str, max_width: f32, size: f32, line_h: f32, pad_y: f32) -> Vec<WrapLine> {
    let metrics = measureText(text, size);
    let chars: Vec<char> = text.chars().collect();
    let mut lines = Vec::new();
    let mut start = 0;
    let mut y = pad_y;
    while start < chars.len() {
        let mut end = start + 1;
        while end < chars.len() && metrics.offsets[end + 1] - metrics.offsets[start] <= max_width {
            end += 1;
        }
        let line_text: String = chars[start..end].iter().collect();
        let width = metrics.offsets[end] - metrics.offsets[start];
        let x = ((max_width - width).max(0.0)) / 2.0;
        lines.push(WrapLine { start, text: line_text, x, y });
        y += line_h;
        start = end;
    }
    if lines.is_empty() {
        lines.push(WrapLine { start: 0, text: String::new(), x: 0.0, y: pad_y });
    }
    lines
}

/// 由局部 x（相对行文本起点）反解行内字符下标：越过字符中点则落在其后。
pub fn index_at_x(line: &str, target: f32, size: f32) -> usize {
    let metrics = measureText(line, size);
    let count = line.chars().count();
    for i in 0..count {
        let left = metrics.offsets[i];
        let right = metrics.offsets.get(i + 1).copied().unwrap_or(metrics.width);
        if target < (left + right) * 0.5 {
            return i;
        }
    }
    count
}

/// 把相对框左上角的指针坐标换算成全文字符下标。
pub fn index_at_point(lines: &[WrapLine], lx: f32, ly: f32, size: f32, line_h: f32, pad_y: f32) -> usize {
    let li = ((ly - pad_y) / line_h).floor().clamp(0.0, lines.len().saturating_sub(1) as f32) as usize;
    let line = &lines[li];
    line.start + index_at_x(&line.text, lx - line.x, size)
}

/// 全文字符下标对应的光标坐标（相对文本可用区左上角）。
pub fn caret_point(text: &str, lines: &[WrapLine], cursor: usize, size: f32) -> (f32, f32) {
    let metrics = measureText(text, size);
    let li = lines
        .iter()
        .rposition(|l| l.start <= cursor)
        .unwrap_or(0);
    let line = &lines[li];
    let x = line.x + metrics.offsets.get(cursor).copied().unwrap_or(metrics.width)
        - metrics.offsets.get(line.start).copied().unwrap_or(0.0);
    (x, line.y)
}

/// 组合并绘制多行改名框。`x, y` 为相对列表 pane 的坐标，`(ox, oy)` 为 pane 在窗口中的偏移。
pub fn draw(x: f32, y: f32, w: f32, min_h: f32, size: f32, line_h: f32, field: InputFieldState) {
    let c = currentColorScheme();
    let text = field.text();
    let focused = field.isFocused();
    let max_w = (w - 2.0 * PAD_X).max(20.0);
    let lines = wrap_lines(&text, max_w, size, line_h, PAD_Y);
    let h = min_h.max(PAD_Y * 2.0 + lines.len() as f32 * line_h);

    // 输入框局部底色 + 聚焦指示条（对齐 InputField 的 indicatorLine）。
    widgets::rrect(x, y, w, h, 6.0, c.surfaceContainerHighest);
    widgets::rect(x + 2.0, y + h - 2.0, w - 4.0, 2.0, if focused { c.primary } else { c.outlineVariant });

    // 选择高亮：逐行求交集，跨行时每段独立绘制。
    let selection = field.selection();
    if let Some((sel_start, sel_end)) = selection {
        if sel_end > sel_start {
            let metrics = measureText(&text, size);
            for line in &lines {
                let line_end = line.start + line.text.chars().count();
                let a = sel_start.max(line.start);
                let b = sel_end.min(line_end);
                if b <= a {
                    continue;
                }
                let sx = line.x + metrics.offsets[a] - metrics.offsets[line.start];
                let sw = (metrics.offsets[b] - metrics.offsets[a]).max(2.0);
                widgets::rect(
                    x + PAD_X + sx,
                    y + line.y,
                    sw,
                    size,
                    [c.primary[0], c.primary[1], c.primary[2], 0.35],
                );
            }
        }
    }

    for line in &lines {
        widgets::text(&line.text, x + PAD_X + line.x, y + line.y, size, c.onSurface);
    }

    if focused && !field.hasSelection() {
        let (cx, cy) = caret_point(&text, &lines, field.cursor(), size);
        widgets::rect(x + PAD_X + cx, y + cy + 1.0, 2.0, size - 2.0, c.primary);
    }

    // 指针交互：Down 抢焦点并定位光标，Move 拖选；事件坐标为窗口绝对坐标，
    // 需减去 pane 偏移与框位置得到相对文本可用区的坐标。
    let (ox, oy) = currentComposer().layout_offset();
    let bx = ox + x + PAD_X;
    let by = oy + y;
    let pointer_field = field;
    currentComposer().registerPointer(x, y, w, h, move |event: &PointerInputEvent| {
        let local = |e: &PointerInputEvent| {
            let lines = wrap_lines(&pointer_field.text(), max_w, size, line_h, PAD_Y);
            index_at_point(&lines, e.x - bx, e.y - by, size, line_h, PAD_Y)
        };
        match event.phase {
            PointerPhase::Down => {
                if !pointer_field.isFocused() {
                    pointer_field.focus();
                }
                pointer_field.beginSelection(local(event));
                true
            }
            PointerPhase::Move => {
                pointer_field.extendSelectionTo(local(event));
                true
            }
            _ => true,
        }
    });
    currentComposer().registerKey(move |key| field.handleKey(key));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_lines_folds_long_name_and_centers_each_line() {
        let lines = wrap_lines("abcdefghij", 30.0, 10.0, 14.0, 2.0);
        assert!(lines.len() >= 2);
        assert_eq!(lines[0].start, 0);
        assert_eq!(lines[1].start, lines[0].text.chars().count());
        assert_eq!(lines.iter().map(|l| l.text.as_str()).collect::<String>(), "abcdefghij");
        for line in &lines {
            assert!(line.x >= 0.0);
        }
        assert_eq!(lines[0].y, 2.0);
        assert_eq!(lines[1].y, 2.0 + 14.0);
    }

    #[test]
    fn wrap_lines_empty_text_has_one_blank_line() {
        let lines = wrap_lines("", 40.0, 12.0, 16.0, 2.0);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "");
        assert_eq!(lines[0].start, 0);
    }

    #[test]
    fn index_at_point_maps_wrapped_lines_back_to_char_offset() {
        let lines = wrap_lines("abcdefghij", 30.0, 10.0, 14.0, 2.0);
        let first = &lines[0];
        assert_eq!(
            index_at_point(&lines, first.x + measureText(&first.text, 10.0).width, first.y, 10.0, 14.0, 2.0),
            first.text.chars().count()
        );
        assert_eq!(index_at_point(&lines, 0.0, lines[1].y, 10.0, 14.0, 2.0), lines[1].start);
        let last = lines.last().unwrap();
        assert_eq!(
            index_at_point(&lines, last.x + measureText(&last.text, 10.0).width, last.y + 100.0, 10.0, 14.0, 2.0),
            "abcdefghij".chars().count()
        );
    }

    #[test]
    fn caret_point_tracks_cursor_across_lines() {
        let lines = wrap_lines("abcdefghij", 30.0, 10.0, 14.0, 2.0);
        let (_, y0) = caret_point("abcdefghij", &lines, 0, 10.0);
        let (_, y1) = caret_point("abcdefghij", &lines, lines[1].start, 10.0);
        let (_, y_end) = caret_point("abcdefghij", &lines, 10, 10.0);
        assert_eq!(y0, 2.0);
        assert_eq!(y1, 2.0 + 14.0);
        assert_eq!(y_end, lines.last().unwrap().y);
    }
}
