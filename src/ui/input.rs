//! 全局快捷键：rustmp 把 Ctrl/⌘ 组合归一成语义键，这里只做 Intent 映射。
//! 事件先交给焦点控件（`focus::dispatch`），没被消费才走全局快捷键。

use rustmp::runtime::runtime::interaction::InteractionKey;
use rustmp::runtime::prelude::currentComposer;

use crate::mvi::{Intent, dispatch};

use super::{focus, list};

/// 网格视图每行格子数；详情/列表返回 1（上下一行、左右不导航）。
pub fn grid_cols() -> usize {
    list::grid_column_count()
}

fn focus_pos() -> (Option<usize>, usize) {
    crate::state::peek(|m| {
        let tab = m.tab();
        let count = tab.row_count();
        let idx = tab.focus.as_ref().and_then(|p| tab.index_of(p));
        (idx, count)
    })
}

/// 左右键不能跨行：行首再按左、行尾再按右都保持原样。
fn can_move_horizontal(delta: i32) -> bool {
    let cols = grid_cols();
    if cols <= 1 {
        return false;
    }
    let (idx, count) = focus_pos();
    match (delta, idx) {
        (-1, Some(i)) => i % cols > 0,
        (1, Some(i)) => i + 1 < count && i % cols + 1 < cols,
        (1, None) => count > 0,
        _ => false,
    }
}

fn global(key: &InteractionKey) -> bool {
    let intent = match key {
        InteractionKey::Copy => Intent::CopySelection { cut: false },
        InteractionKey::Cut => Intent::CopySelection { cut: true },
        InteractionKey::Paste => Intent::Paste,
        InteractionKey::SelectAll => Intent::SelectAll,
        InteractionKey::Escape => Intent::Escape,
        InteractionKey::Enter => Intent::OpenFocused,
        InteractionKey::Backspace => Intent::Back,
        InteractionKey::Delete => Intent::Delete { permanent: false },
        InteractionKey::ArrowLeft if can_move_horizontal(-1) => Intent::MoveFocus {
            delta: -1, extend: false, page: false,
        },
        InteractionKey::ArrowRight if can_move_horizontal(1) => Intent::MoveFocus {
            delta: 1, extend: false, page: false,
        },
        InteractionKey::ArrowLeft | InteractionKey::ArrowRight => return false,
        InteractionKey::ArrowUp => Intent::MoveFocus {
            delta: -(grid_cols() as i32), extend: false, page: false,
        },
        InteractionKey::ArrowDown => Intent::MoveFocus {
            delta: grid_cols() as i32, extend: false, page: false,
        },
        InteractionKey::SelectLeft if can_move_horizontal(-1) => Intent::MoveFocus {
            delta: -1, extend: true, page: false,
        },
        InteractionKey::SelectRight if can_move_horizontal(1) => Intent::MoveFocus {
            delta: 1, extend: true, page: false,
        },
        InteractionKey::SelectLeft | InteractionKey::SelectRight => return false,
        InteractionKey::SelectUp => Intent::MoveFocus {
            delta: -(grid_cols() as i32), extend: true, page: false,
        },
        InteractionKey::SelectDown => Intent::MoveFocus {
            delta: grid_cols() as i32, extend: true, page: false,
        },
        InteractionKey::Home => Intent::JumpFocus(0),
        InteractionKey::End => {
            let n = crate::state::peek(|m| m.tab().row_count());
            Intent::JumpFocus(n.saturating_sub(1))
        }
        InteractionKey::Character(' ') => Intent::QuickLook,
        InteractionKey::Character(c) if c.is_ascii_alphanumeric() => Intent::TypeAhead(*c),
        _ => return false,
    };
    dispatch(intent);
    true
}

fn on_key(key: &InteractionKey) -> bool {
    // 地址栏编辑优先：Enter 提交路径，Esc 放弃；框架输入框在 Enter/Esc 时会 blur 并把
    // 键让出来，所以这里能收到。
    if crate::state::address_edit() {
        match key {
            InteractionKey::Enter => {
                dispatch(Intent::EndAddress {
                    apply: true,
                    text: crate::state::address_state().get(),
                });
                return true;
            }
            InteractionKey::Escape => {
                dispatch(Intent::EndAddress {
                    apply: false,
                    text: crate::state::address_state().get(),
                });
                return true;
            }
            _ => {}
        }
    }
    // 就地改名优先：Enter 提交，Esc 取消，不让列表把 Enter 当成打开。
    if let Some(path) = crate::state::rename_path() {
        match key {
            InteractionKey::Enter => {
                // 编辑框因过滤/滚动不在画面上时，别让看不见的输入框吞掉 Enter。
                if crate::state::rename_row().is_none() {
                    dispatch(Intent::CancelRename);
                    return true;
                }
                dispatch(Intent::CommitRename {
                    path,
                    name: crate::state::rename_text().get(),
                });
                return true;
            }
            InteractionKey::Escape => {
                dispatch(Intent::CancelRename);
                return true;
            }
            _ => {}
        }
    }
    // 焦点优先：树 / 列表等控件先消费，未消费才落到全局语义。
    if focus::dispatch(key) {
        return true;
    }
    global(key)
}

/// 在窗口内容里登记一次全局键盘处理器。
pub fn install_shortcuts() {
    currentComposer().registerKey(on_key);
}

/// 供窗口事件组件兜底调用（处理 rustmp 未归一成 `InteractionKey` 的键）。
pub fn on_raw_key(key: &str) -> bool {
    let intent = match key {
        "Space" => Intent::QuickLook,
        "F2" => {
            // 改名中再次按 F2 会重置输入缓冲，直接忽略。
            if crate::state::rename_path().is_some() {
                return true;
            }
            Intent::RenameFocused
        }
        "F5" => Intent::Refresh,
        "F6" => Intent::ToggleHidden,
        "F9" => Intent::Properties(None),
        "F3" => {
            let q = crate::state::search_state().get();
            Intent::SearchRecursive(q)
        }
        "PageUp" => Intent::MoveFocus {
            delta: -(grid_cols() as i32) * 10,
            extend: false,
            page: false,
        },
        "PageDown" => Intent::MoveFocus {
            delta: grid_cols() as i32 * 10,
            extend: false,
            page: false,
        },
        _ => return false,
    };
    dispatch(intent);
    true
}
