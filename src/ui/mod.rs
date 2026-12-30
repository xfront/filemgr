//! UI 层：全部基于同级 rustmp 的 Material3 + DrawCmd + registerHit 实现。

pub mod devicon;
pub mod dialogs;
pub mod widgets;
pub mod focus;
pub mod hover;
pub mod icons;
pub mod image;
pub mod input;
pub mod list;
pub mod menu;
pub mod preview;
pub mod rename_field;
pub mod shell;
pub mod theme;

/// 滚动条拖动/点击会话直接复用 rustmp 控件层实现（含滑块拖拽与轨道点击跳段）。
pub use rustmp::material3::scrollbar::ScrollbarDrag as ScrollDrag;

#[cfg(test)]
mod tests {
    use super::ScrollDrag;

    #[test]
    fn scroll_drag_maps_pointer_to_range() {
        let drag = ScrollDrag {
            startY: 100.0,
            startScroll: 0,
            trackH: 300.0,
            thumbH: 60.0,
            range: 100,
        };
        assert_eq!(drag.scrollAt(100.0), 0);
        assert_eq!(drag.scrollAt(220.0), 50);
        assert_eq!(drag.scrollAt(340.0), 100);
        assert_eq!(drag.scrollAt(-1000.0), 0);
        assert_eq!(drag.scrollAt(1000.0), 100);
    }

    #[test]
    fn scroll_drag_starts_from_current_position() {
        let drag = ScrollDrag {
            startY: 100.0,
            startScroll: 30,
            trackH: 300.0,
            thumbH: 60.0,
            range: 100,
        };
        assert_eq!(drag.scrollAt(100.0), 30);
        assert_eq!(drag.scrollAt(220.0), 80);
        assert_eq!(drag.scrollAt(4.0), 0);
    }
}
