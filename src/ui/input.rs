//! 全局快捷键：README「Keyboard shortcuts」表里所有按键都在这里映射成 Intent。
//!
//! 事件先交给全局组合键层，再按「地址栏 / 改名 → 模态 → 焦点控件 → 列表语义」的顺序分发。
//! 组合键处理器在 [`super::shell::Shell`] 组合的最后登记，因此 `dispatchKey` 逆序分发时
//! 它先于框架 `InputField` 的处理器运行：Ctrl+T 不会被搜索框当成字符 't' 插进去。
//! 修饰键快照由窗口事件侧 `ModifiersChanged` 更新，不依赖全局缓存的事后同步。

use std::cell::Cell;

use rustmp::runtime::runtime::interaction::InteractionKey;
use rustmp::runtime::prelude::currentComposer;

use crate::mvi::{Intent, dispatch};
use crate::state::{self, MainCell, ViewMode};

use super::{focus, list};

/// 事件侧修饰键状态；macOS 上 `Command` (`meta`) 与 `Ctrl` 等价。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Mods {
    pub const NONE: Self = Self { ctrl: false, shift: false, alt: false, meta: false };

    /// Ctrl/⌘ 主修饰键。
    pub fn command(self) -> bool {
        self.ctrl || self.meta
    }

    /// 没有任何修饰键（字母/数字首字母跳转只用这种状态）。
    pub fn plain(self) -> bool {
        !(self.ctrl || self.shift || self.alt || self.meta)
    }
}

static MODS: MainCell<Cell<Mods>> = MainCell::new(Cell::new(Mods::NONE));
static TEXT_EDIT: MainCell<Cell<bool>> = MainCell::new(Cell::new(false));

/// 由窗口事件侧收到 `ModifiersChanged` 时调用。
pub fn set_mods(m: Mods) {
    MODS.set(m);
}

pub fn mods() -> Mods {
    MODS.get()
}

/// 组合期标记搜索框是否持有焦点，避免把搜索框里的文字输入当成列表快捷键。
pub fn set_text_edit(on: bool) {
    TEXT_EDIT.set(on);
}

fn text_edit() -> bool {
    TEXT_EDIT.get()
}

/// README 中的组合键 → Intent；`active` 是当前标签页下标（供 Ctrl+W 关闭）。
///
/// 纯函数，便于逐条回归测试；`None` 表示不是组合快捷键，继续走语义键分发。
pub fn shortcut_intent(key: &InteractionKey, m: Mods, active: usize) -> Option<Intent> {
    if m.command() && !m.alt && !m.shift {
        match key {
            InteractionKey::Character('t' | 'T') => return Some(Intent::NewTab(None)),
            InteractionKey::Character('w' | 'W') => return Some(Intent::CloseTab(active)),
            InteractionKey::Character('l' | 'L' | 'd' | 'D') => return Some(Intent::BeginAddress),
            InteractionKey::Character('f' | 'F') => return Some(Intent::FocusSearch),
            InteractionKey::Character('z' | 'Z') => return Some(Intent::Undo),
            InteractionKey::Character('y' | 'Y') => return Some(Intent::Redo),
            InteractionKey::Character('i' | 'I') => return Some(Intent::InvertSelection),
            InteractionKey::Character('r' | 'R') => return Some(Intent::Refresh),
            InteractionKey::Character('p' | 'P') => return Some(Intent::TogglePreview),
            InteractionKey::Character('e' | 'E') => return Some(Intent::ToggleDark),
            InteractionKey::Character('0') => {
                return Some(Intent::SetViewMode(ViewMode::Details));
            }
            InteractionKey::Backspace => return Some(Intent::Up),
            _ => {}
        }
    }
    if m.command() && !m.alt && m.shift {
        if matches!(key, InteractionKey::Character('n' | 'N')) {
            return Some(Intent::NewFolder);
        }
    }
    if m.alt && !m.command() {
        match key {
            InteractionKey::ArrowLeft => return Some(Intent::Back),
            InteractionKey::ArrowRight => return Some(Intent::Forward),
            InteractionKey::ArrowUp => return Some(Intent::Up),
            InteractionKey::ArrowDown => return Some(Intent::OpenFocused),
            InteractionKey::Enter => return Some(Intent::Properties(None)),
            InteractionKey::Character(c @ '1'..='4') => {
                return Some(Intent::ActivateTab((*c as u8 - b'1') as usize));
            }
            _ => {}
        }
    }
    if m.shift && !m.command() && !m.alt && matches!(key, InteractionKey::Delete) {
        return Some(Intent::Delete { permanent: true });
    }
    None
}

/// 只有无修饰键的字母/数字才触发首字母跳转，避免 Ctrl+T 之类变成跳到 T 开头的项。
fn allow_type_ahead(m: Mods, c: char) -> bool {
    m.plain() && c.is_ascii_alphanumeric()
}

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
    let m = mods();
    let intent = match key {
        InteractionKey::Copy => Intent::CopySelection { cut: false },
        InteractionKey::Cut => Intent::CopySelection { cut: true },
        InteractionKey::Paste => Intent::Paste,
        InteractionKey::SelectAll => Intent::SelectAll,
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
        InteractionKey::Character(c) if allow_type_ahead(m, *c) => Intent::TypeAhead(*c),
        _ => return false,
    };
    dispatch(intent);
    true
}

fn on_key(key: &InteractionKey) -> bool {
    let m = mods();
    // Esc 逐层退出浮层 / 编辑态 / 搜索词，优先于模态拦截。
    if *key == InteractionKey::Escape {
        if state::address_edit() {
            dispatch(Intent::EndAddress {
                apply: false,
                text: state::address_state().get(),
            });
        } else if state::rename_path().is_some() {
            dispatch(Intent::CancelRename);
        } else {
            dispatch(Intent::Escape);
        }
        return true;
    }
    // README 组合快捷键优先于文本框：Ctrl+T / Ctrl+F 等不能在编辑框里插字符。
    if let Some(intent) = shortcut_intent(key, m, state::peek(|x| x.active)) {
        dispatch(intent);
        return true;
    }
    // 模态浮层打开时除 Esc 外不让列表快捷键穿透。
    if state::modal_open() {
        return false;
    }
    // 地址栏编辑优先：Enter 提交路径；其余编辑键交给框架输入框。
    if state::address_edit() {
        if *key == InteractionKey::Enter {
            dispatch(Intent::EndAddress {
                apply: true,
                text: state::address_state().get(),
            });
            return true;
        }
        return false;
    }
    // 就地改名优先：Enter 提交，不让列表把 Enter 当成打开。
    if let Some(path) = state::rename_path() {
        if *key == InteractionKey::Enter {
            // 编辑框因过滤/滚动不在画面上时，别让看不见的输入框吞掉 Enter。
            if state::rename_row().is_none() {
                dispatch(Intent::CancelRename);
            } else {
                dispatch(Intent::CommitRename {
                    path,
                    name: state::rename_text().get(),
                });
            }
            return true;
        }
        return false;
    }
    // 搜索框持有焦点时编辑键（含空格）归输入框，不触发 QuickLook / 首字母跳转。
    if text_edit() {
        return false;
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
    let editing = state::address_edit() || state::rename_path().is_some() || text_edit();
    let intent = match key {
        "Space" if !editing && !state::modal_open() => Intent::QuickLook,
        "F2" => {
            if state::modal_open() || editing {
                // 改名中再次按 F2 会重置输入缓冲，直接忽略。
                return true;
            }
            Intent::RenameFocused
        }
        "F3" => {
            if state::modal_open() || state::address_edit() || state::rename_path().is_some() {
                return true;
            }
            let q = crate::state::search_state().get();
            Intent::SearchRecursive(q)
        }
        "F5" | "F6" | "F9" if !state::modal_open() => match key {
            "F5" => Intent::Refresh,
            "F6" => Intent::ToggleHidden,
            _ => Intent::Properties(None),
        },
        "PageUp" if !editing && !state::modal_open() => Intent::MoveFocus {
            delta: -(grid_cols() as i32) * 10,
            extend: false,
            page: false,
        },
        "PageDown" if !editing && !state::modal_open() => Intent::MoveFocus {
            delta: grid_cols() as i32 * 10,
            extend: false,
            page: false,
        },
        _ => return false,
    };
    dispatch(intent);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd() -> Mods {
        Mods { ctrl: true, ..Mods::NONE }
    }
    fn alt() -> Mods {
        Mods { alt: true, ..Mods::NONE }
    }
    fn shift() -> Mods {
        Mods { shift: true, ..Mods::NONE }
    }
    fn ch(c: char) -> InteractionKey {
        InteractionKey::Character(c)
    }

    #[test]
    fn ctrl_shortcuts_map_to_readme_actions() {
        let cases = [
            (ch('t'), cmd(), "Ctrl+T new tab"),
            (ch('w'), cmd(), "Ctrl+W close tab"),
            (ch('l'), cmd(), "Ctrl+L address"),
            (ch('d'), cmd(), "Ctrl+D address"),
            (ch('f'), cmd(), "Ctrl+F search"),
            (ch('z'), cmd(), "Ctrl+Z undo"),
            (ch('y'), cmd(), "Ctrl+Y redo"),
            (ch('i'), cmd(), "Ctrl+I invert"),
            (ch('r'), cmd(), "Ctrl+R refresh"),
            (ch('p'), cmd(), "Ctrl+P preview"),
            (ch('e'), cmd(), "Ctrl+E dark"),
            (ch('0'), cmd(), "Ctrl+0 details"),
            (InteractionKey::Backspace, cmd(), "Ctrl+Backspace parent"),
        ];
        for (key, m, label) in cases {
            assert!(shortcut_intent(&key, m, 2).is_some(), "{label}");
        }
        assert!(matches!(shortcut_intent(&ch('w'), cmd(), 3), Some(Intent::CloseTab(3))));
        assert!(matches!(
            shortcut_intent(&ch('0'), cmd(), 0),
            Some(Intent::SetViewMode(ViewMode::Details))
        ));
        assert!(matches!(
            shortcut_intent(&ch('N'), Mods { shift: true, ..cmd() }, 0),
            Some(Intent::NewFolder)
        ));
        // 不带 Shift 的 Ctrl+N 不等于新建文件夹。
        assert!(shortcut_intent(&ch('n'), cmd(), 0).is_none());
    }

    #[test]
    fn alt_shortcuts_map_to_navigation_and_tabs() {
        assert!(matches!(shortcut_intent(&InteractionKey::ArrowLeft, alt(), 0), Some(Intent::Back)));
        assert!(matches!(shortcut_intent(&InteractionKey::ArrowRight, alt(), 0), Some(Intent::Forward)));
        assert!(matches!(shortcut_intent(&InteractionKey::ArrowUp, alt(), 0), Some(Intent::Up)));
        assert!(matches!(shortcut_intent(&InteractionKey::ArrowDown, alt(), 0), Some(Intent::OpenFocused)));
        assert!(matches!(shortcut_intent(&InteractionKey::Enter, alt(), 0), Some(Intent::Properties(None))));
        for i in 1..=4 {
            let key = ch(std::char::from_digit(i, 10).unwrap());
            assert!(matches!(
                shortcut_intent(&key, alt(), 0),
                Some(Intent::ActivateTab(n)) if n == (i - 1) as usize
            ));
        }
    }

    #[test]
    fn shift_delete_asks_for_permanent_delete() {
        assert!(matches!(
            shortcut_intent(&InteractionKey::Delete, shift(), 0),
            Some(Intent::Delete { permanent: true })
        ));
        assert!(shortcut_intent(&InteractionKey::Delete, Mods::NONE, 0).is_none());
    }

    #[test]
    fn command_works_as_ctrl_on_macos() {
        let meta = Mods { meta: true, ..Mods::NONE };
        assert!(matches!(shortcut_intent(&ch('t'), meta, 0), Some(Intent::NewTab(None))));
        assert!(matches!(
            shortcut_intent(&ch('N'), Mods { meta: true, shift: true, ..Mods::NONE }, 0),
            Some(Intent::NewFolder)
        ));
    }

    #[test]
    fn type_ahead_requires_no_modifiers() {
        assert!(allow_type_ahead(Mods::NONE, 'a'));
        assert!(allow_type_ahead(Mods::NONE, '7'));
        assert!(!allow_type_ahead(cmd(), 't'));
        assert!(!allow_type_ahead(alt(), '1'));
        assert!(!allow_type_ahead(shift(), 'A'));
        assert!(!allow_type_ahead(Mods::NONE, ' '));
    }
}
