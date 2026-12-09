//! 全局键盘快捷键。
//!
//! 引擎的 `NavKey` 不带修饰键，文本框也会吃掉方向键，所以统一在 `raw_input` 层拦截：
//! 这里返回 `true` 表示已消费，`false` 才继续走默认路由（文本输入 / 滚动）。

use compose::layout::viewport_size;
use compose::raw_input::{RawEvent, install};
use compose::render::current_window;

use crate::mvi::{Intent, dispatch};
use crate::state;
use crate::ui::menu;

/// 当前按住的修饰键 `(Ctrl, Shift, Alt)`。
///
/// 点击回调拿不到修饰键（引擎的点击模型不带 modifier），而列表的多选语义是「按下 Ctrl
/// 再点」，取值时刻在鼠标事件里，所以读引擎的实时修饰键状态：三个桌面平台同源（winit 的
/// `ModifiersChanged`），不必像 Windows 那样去问系统。
///
/// macOS 上承担这个语义的是 Command（Ctrl 反而没人用），所以那边把 Command 算进 Ctrl。
pub fn mods() -> (bool, bool, bool) {
    let m = compose::raw_input::modifiers();
    (
        m.ctrl || (cfg!(target_os = "macos") && m.meta),
        m.shift,
        m.alt,
    )
}

/// 每次重组都可调用：同窗口重复登记会覆盖旧处理器。
pub fn install_shortcuts() {
    let Some(handle) = current_window() else {
        return;
    };
    install(handle, |ev, w, _h| on_event(ev, w));
}

fn on_event(ev: &RawEvent, win_w: f32) -> bool {
    // 模态浮层/菜单打开时，键盘一律不穿透到背后的列表；鼠标仍交给浮层自己的命中链。
    if state::modal_open() || menu::is_open() {
        let RawEvent::Key(k) = ev else { return false };
        if !k.press {
            return false;
        }
        if k.key == "Escape" {
            if menu::is_open() {
                return menu::escape();
            }
            dispatch(Intent::Escape);
            return true;
        }
        // 对话框里的搜索框等控件仍需要正常输入；Esc 已在上面单独处理。
        if state::modal_open() && compose::material::widgets::InputFocused() {
            return false;
        }
        return true;
    }

    // 鼠标三事件先看地址栏是否失焦，再给标签页拖拽和列表的橡皮筋框选判定。
    match ev {
        RawEvent::Press { x, y, .. } => {
            let (vw, _) = viewport_size();
            let scale = if vw > 0.0 { win_w / vw } else { 1.0 };
            if state::address_edit() && !super::shell::address_hit(*x / scale, *y / scale) {
                dispatch(Intent::EndAddress {
                    apply: false,
                    text: state::address_text(),
                });
            }
        }
        _ => {}
    }
    match ev {
        RawEvent::Press { .. } | RawEvent::Move { .. } | RawEvent::Release { .. } => {
            if super::shell::tab_mouse(ev, win_w) {
                return true;
            }
            return super::list::marquee_mouse(ev, win_w);
        }
        _ => {}
    }
    let RawEvent::Key(k) = ev else { return false };
    if !k.press {
        return false;
    }
    let key = k.key.as_str();
    // 用事件自带的修饰键状态：`mods()` 读的是全局缓存，可能比 `ModifiersChanged`
    // 慢一帧。单独按 Ctrl 的那一帧若读成 false，"ControlLeft" 就会漏到 type-ahead。
    let ctrl = k.ctrl || (cfg!(target_os = "macos") && k.meta);
    let shift = k.shift;
    let alt = k.alt;
    let field_focus = compose::material::widgets::InputFocused();

    // 文本框里：只处理「取消编辑」级别的键，其余交回输入路由。
    if field_focus {
        if key == "Escape" {
            if state::rename_row().is_some() {
                dispatch(Intent::CancelRename);
                return true;
            }
            if state::address_edit() {
                dispatch(Intent::EndAddress {
                    apply: false,
                    text: state::address_text(),
                });
                return true;
            }
            // 剩下唯一能聚焦的就是搜索框：Esc = 清空搜索（Win11 行为），
            // 有递归搜索在跑也一并取消。
            dispatch(Intent::Escape);
            return true;
        }
        return ctrl && handle_editing_shortcuts(key, shift);
    }

    if let Some(i) = fn_key(key) {
        return match i {
            1 => {
                menu::close();
                true
            }
            2 => {
                dispatch(Intent::RenameFocused);
                true
            }
            3 => {
                dispatch(Intent::SearchRecursive(state::query()));
                true
            }
            5 => {
                dispatch(Intent::Refresh);
                true
            }
            6 => {
                dispatch(Intent::ToggleHidden);
                true
            }
            9 => {
                dispatch(Intent::Properties(None));
                true
            }
            _ => false,
        };
    }

    if ctrl {
        return match key.to_ascii_lowercase().as_str() {
            "n" if shift => {
                dispatch(Intent::NewFolder);
                true
            }
            "t" => {
                dispatch(Intent::NewTab(None));
                true
            }
            "w" => {
                dispatch(Intent::CloseTab(state::active_index()));
                true
            }
            "l" | "d" if !alt => {
                dispatch(Intent::BeginAddress);
                true
            }
            "c" => {
                dispatch(Intent::CopySelection { cut: false });
                true
            }
            "x" => {
                dispatch(Intent::CopySelection { cut: true });
                true
            }
            "v" => {
                dispatch(Intent::Paste);
                true
            }
            "z" if shift => {
                dispatch(Intent::Redo);
                true
            }
            "z" => {
                dispatch(Intent::Undo);
                true
            }
            "y" => {
                dispatch(Intent::Redo);
                true
            }
            "a" => {
                dispatch(Intent::SelectAll);
                true
            }
            "i" => {
                dispatch(Intent::InvertSelection);
                true
            }
            "r" => {
                dispatch(Intent::Refresh);
                true
            }
            "p" => {
                dispatch(Intent::TogglePreview);
                true
            }
            "e" => {
                dispatch(Intent::ToggleDark);
                true
            }
            "f" => {
                dispatch(Intent::FocusSearch);
                true
            }
            "backspace" => {
                dispatch(Intent::Up);
                true
            }
            "0" => {
                dispatch(Intent::ZoomReset);
                true
            }
            _ => false,
        };
    }

    if alt {
        return match key {
            "ArrowLeft" => {
                dispatch(Intent::Back);
                true
            }
            "ArrowRight" => {
                dispatch(Intent::Forward);
                true
            }
            "ArrowUp" => {
                dispatch(Intent::Up);
                true
            }
            "ArrowDown" => {
                dispatch(Intent::OpenFocused);
                true
            }
            "d" | "D" => {
                dispatch(Intent::BeginAddress);
                true
            }
            "Enter" => {
                dispatch(Intent::Properties(None));
                true
            }
            "1" | "2" | "3" | "4" => {
                if let Some(i) = key.chars().next().and_then(|c| c.to_digit(10)) {
                    let idx = (i - 1) as usize;
                    if idx < state::tab_count() {
                        dispatch(Intent::ActivateTab(idx));
                    }
                }
                true
            }
            _ => false,
        };
    }

    match key {
        // Esc 先关右键菜单（和 Win11 一致），再退到「取消编辑 / 清搜索」这一层。
        "Escape" => {
            super::list::cancel_pending_rename();
            if menu::escape() {
                true
            } else if state::can_escape() {
                dispatch(Intent::Escape);
                true
            } else {
                false
            }
        }
        "Enter" => {
            dispatch(Intent::OpenFocused);
            true
        }
        "Backspace" => {
            dispatch(Intent::Back);
            true
        }
        "Delete" => {
            dispatch(Intent::Delete { permanent: shift });
            true
        }
        " " | "Space" => {
            dispatch(Intent::QuickLook);
            true
        }
        "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" => {
            let delta = arrow_delta(key, grid_columns());
            if delta == 0 {
                return false;
            }
            dispatch(Intent::MoveFocus {
                delta,
                extend: shift,
                page: false,
            });
            true
        }
        "PageUp" => {
            // reducer 里 page 会再乘 10：网格按 10 行算，详情按 10 行算。
            let cols = grid_columns();
            dispatch(Intent::MoveFocus {
                delta: if cols > 0 { -cols } else { -1 },
                extend: shift,
                page: true,
            });
            true
        }
        "PageDown" => {
            let cols = grid_columns();
            dispatch(Intent::MoveFocus {
                delta: if cols > 0 { cols } else { 1 },
                extend: shift,
                page: true,
            });
            true
        }
        "Home" => {
            dispatch(Intent::JumpFocus(0));
            true
        }
        "End" => {
            dispatch(Intent::JumpFocus(state::row_count().saturating_sub(1)));
            true
        }
        _ => {
            // 首字母跳转（type-ahead）：只认单字符键。
            match typeahead_char(key) {
                Some(ch) => {
                    dispatch(Intent::TypeAhead(ch));
                    true
                }
                None => false,
            }
        }
    }
}

/// 文本框内的 Ctrl+C/V/X/A：交给库的输入路由处理，这里只放行。
fn handle_editing_shortcuts(_key: &str, _shift: bool) -> bool {
    false
}

fn fn_key(key: &str) -> Option<u8> {
    let n = key.strip_prefix('F')?.parse::<u8>().ok()?;
    (n <= 12).then_some(n)
}

/// 首字母跳转只接受单字符键。`"ControlLeft"` 这类命名键不能读首字符当成字母，
/// 否则单独按 Ctrl（大图标视图里尤其明显）会跳到以 C 开头的项。
fn typeahead_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if ch.is_alphanumeric() || ch == '.' || ch == '_' => Some(ch),
        _ => None,
    }
}

/// 方向键步长。网格索引按行主序排：左右是相邻格（±1），上下是整行（±cols）；
/// 详情/列表视图 cols=0，上下 ±1、左右不导航。
fn arrow_delta(key: &str, cols: i32) -> i32 {
    match key {
        "ArrowUp" => if cols > 0 { -cols } else { -1 },
        "ArrowDown" => if cols > 0 { cols } else { 1 },
        "ArrowLeft" => if cols > 0 { -1 } else { 0 },
        "ArrowRight" => if cols > 0 { 1 } else { 0 },
        _ => 0,
    }
}

/// 网格视图一行几列 —— 上下/翻页键步长据此计算。
fn grid_columns() -> i32 {
    match state::view_mode() {
        state::ViewMode::Details | state::ViewMode::List => 0,
        m => {
            let (cw, _) = m.cell();
            super::list::grid_cols(cw) as i32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_delta_follows_grid_row_major_order() {
        // 网格：左右相邻格，上下整行，不能把方向弄反或截断。
        assert_eq!(arrow_delta("ArrowLeft", 10), -1);
        assert_eq!(arrow_delta("ArrowRight", 10), 1);
        assert_eq!(arrow_delta("ArrowUp", 10), -10);
        assert_eq!(arrow_delta("ArrowDown", 10), 10);
        assert_eq!(arrow_delta("ArrowUp", 11), -11);
        assert_eq!(arrow_delta("ArrowDown", 11), 11);
        // 详情/列表：上下逐行，左右不导航。
        assert_eq!(arrow_delta("ArrowUp", 0), -1);
        assert_eq!(arrow_delta("ArrowDown", 0), 1);
        assert_eq!(arrow_delta("ArrowLeft", 0), 0);
        assert_eq!(arrow_delta("ArrowRight", 0), 0);
    }

    #[test]
    fn typeahead_ignores_named_modifier_keys() {
        assert_eq!(typeahead_char("C"), Some('C'));
        assert_eq!(typeahead_char("."), Some('.'));
        assert_eq!(typeahead_char("_"), Some('_'));
        // 修饰键/功能键的命名字符串不能再被读成首字母。
        assert_eq!(typeahead_char("ControlLeft"), None);
        assert_eq!(typeahead_char("ControlRight"), None);
        assert_eq!(typeahead_char("ShiftLeft"), None);
        assert_eq!(typeahead_char("AltRight"), None);
        assert_eq!(typeahead_char("F1"), None);
        assert_eq!(typeahead_char("ArrowUp"), None);
        assert_eq!(typeahead_char(""), None);
    }
}
