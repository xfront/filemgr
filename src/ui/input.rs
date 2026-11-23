//! 全局键盘快捷键。
//!
//! 引擎的 `NavKey` 不带修饰键，文本框也会吃掉方向键，所以统一在 `raw_input` 层拦截：
//! 这里返回 `true` 表示已消费，`false` 才继续走默认路由（文本输入 / 滚动）。

use compose::layout::viewport_size;
use compose::raw_input::{RawEvent, install};
use compose::render::current_window;

use crate::mvi::{Intent, dispatch};
use crate::state;
use crate::ui::{menu, theme};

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
        if state::modal_open() && compose_material::widgets::InputFocused() {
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
    let (ctrl, shift, alt) = mods();
    let field_focus = compose_material::widgets::InputFocused();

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
            let delta = match key {
                "ArrowUp" => -1,
                "ArrowDown" => 1,
                "ArrowLeft" => -grid_columns().min(1),
                _ => grid_columns(),
            };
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
            dispatch(Intent::MoveFocus {
                delta: -1,
                extend: shift,
                page: true,
            });
            true
        }
        "PageDown" => {
            dispatch(Intent::MoveFocus {
                delta: 1,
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
            // 首字母跳转（type-ahead）。
            let ch = key.chars().next().unwrap_or(' ');
            if ch.is_alphanumeric() || ch == '.' || ch == '_' {
                dispatch(Intent::TypeAhead(ch));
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
            let avail = vw
                - theme::SIDEBAR_W
                - 60.0
                - if state::preview_open() {
                    theme::PREVIEW_W
                } else {
                    0.0
                };
            ((avail / cw).floor() as i32).max(1)
        }
    }
}
