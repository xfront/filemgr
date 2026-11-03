//! 全局键盘快捷键。
//!
//! 引擎的 `NavKey` 不带修饰键，文本框也会吃掉方向键，所以统一在 `raw_input` 层拦截：
//! 这里返回 `true` 表示已消费，`false` 才继续走默认路由（文本输入 / 滚动）。

use compose::raw_input::{RawEvent, install};
use compose::render::current_window;

use crate::state;
use crate::ui::{menu, theme};

/// 当前按住的修饰键 `(Ctrl, Shift, Alt)`。
///
/// 点击回调拿不到修饰键（引擎的点击模型不带 modifier），列表的多选语义靠
/// 查询系统异步键盘状态实现，和 Win11 一致：按下才算，松开即失效。
pub fn mods() -> (bool, bool, bool) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
        const VK_SHIFT: i32 = 0x10;
        const VK_CONTROL: i32 = 0x11;
        const VK_MENU: i32 = 0x12;
        // 高位为 1 表示此刻按下（i16 负数），符合「按住 Ctrl 再点」的判定。
        let down = |vk: i32| GetAsyncKeyState(vk) < 0;
        (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU))
    }
    #[cfg(not(windows))]
    {
        (false, false, false)
    }
}

/// 每次重组都可调用：同窗口重复登记会覆盖旧处理器。
pub fn install_shortcuts() {
    let Some(handle) = current_window() else { return };
    install(handle, |ev, w, _h| on_event(ev, w));
}

fn on_event(ev: &RawEvent, win_w: f32) -> bool {
    // 鼠标三事件先给标签页拖拽，再给列表的橡皮筋框选判定。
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
    let ctrl = k.ctrl;
    let shift = k.shift;
    let alt = k.alt;
    let field_focus = compose_material::widgets::InputFocused();

    // 文本框里：只处理「取消编辑」级别的键，其余交回输入路由。
    if field_focus {
        if key == "Escape" {
            if state::rename_row().is_some() {
                state::cancel_rename();
                return true;
            }
            if state::address_edit() {
                state::end_address_edit(false);
                return true;
            }
            return false;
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
                state::begin_rename(state::focus_row_index());
                true
            }
            3 => {
                state::search_recursive(state::query());
                true
            }
            5 => {
                state::refresh();
                true
            }
            6 => {
                state::toggle_hidden();
                true
            }
            9 => {
                state::show_props(None);
                true
            }
            _ => false,
        };
    }

    if ctrl {
        return match key.to_ascii_lowercase().as_str() {
            "n" if shift => {
                state::new_tab(None);
                true
            }
            "t" => {
                state::new_tab(None);
                true
            }
            "w" => {
                state::close_tab(state::active_index());
                true
            }
            "l" | "d" if !alt => {
                state::begin_address_edit();
                true
            }
            "c" => {
                state::copy_selection(false);
                true
            }
            "x" => {
                state::copy_selection(true);
                true
            }
            "v" => {
                state::paste();
                true
            }
            "z" if shift => {
                state::redo();
                true
            }
            "z" => {
                state::undo();
                true
            }
            "y" => {
                state::redo();
                true
            }
            "a" => {
                state::select_all();
                true
            }
            "i" => {
                state::invert_selection();
                true
            }
            "r" => {
                state::refresh();
                true
            }
            "p" => {
                state::toggle_preview();
                true
            }
            "e" => {
                state::toggle_dark();
                true
            }
            "f" => {
                state::begin_address_edit();
                true
            }
            "backspace" => {
                state::up();
                true
            }
            "0" if alt => {
                state::zoom_reset();
                true
            }
            _ => false,
        };
    }

    if alt {
        return match key {
            "ArrowLeft" => {
                state::back();
                true
            }
            "ArrowRight" => {
                state::forward();
                true
            }
            "ArrowUp" => {
                state::up();
                true
            }
            "ArrowDown" => {
                state::open_entry_or_focus();
                true
            }
            "d" | "D" => {
                state::begin_address_edit();
                true
            }
            "1" | "2" | "3" | "4" => {
                if let Some(i) = key.chars().next().and_then(|c| c.to_digit(10)) {
                    let idx = (i - 1) as usize;
                    if idx < state::tab_count() {
                        state::activate_tab(idx);
                    }
                }
                true
            }
            _ => false,
        };
    }

    match key {
        "Escape" => state::escape(),
        "Enter" => {
            state::open_focused();
            true
        }
        "Backspace" => {
            state::back();
            true
        }
        "Delete" => {
            state::delete_selection(shift);
            true
        }
        " " | "Space" => {
            state::toggle_quick_look();
            true
        }
        "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight" => {
            let delta = match key {
                "ArrowUp" => -1,
                "ArrowDown" => 1,
                "ArrowLeft" => -grid_columns().min(1),
                _ => grid_columns(),
            };
            if delta == 0 {
                return false;
            }
            state::move_focus(delta, shift, false);
            true
        }
        "PageUp" => {
            state::move_focus(-1, shift, true);
            true
        }
        "PageDown" => {
            state::move_focus(1, shift, true);
            true
        }
        "Home" => {
            state::jump_focus(0);
            true
        }
        "End" => {
            state::jump_focus(state::row_count().saturating_sub(1));
            true
        }
        _ => {
            // 首字母跳转（type-ahead）。
            let ch = key.chars().next().unwrap_or(' ');
            if ch.is_alphanumeric() || ch == '.' || ch == '_' {
                state::type_ahead(ch);
                true
            } else {
                false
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

/// 网格视图一行几列 —— 左右键步长据此计算。
fn grid_columns() -> i32 {
    match state::view_mode() {
        state::ViewMode::Details | state::ViewMode::List => 0,
        m => {
            let (cw, _) = m.cell();
            let (vw, _) = compose::layout::viewport_size();
            let avail = vw - theme::SIDEBAR_W - 60.0 - if state::preview_open() { theme::PREVIEW_W } else { 0.0 };
            ((avail / cw).floor() as i32).max(1)
        }
    }
}
