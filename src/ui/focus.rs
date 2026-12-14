//! 焦点优先的事件分派：控件认领焦点后，键盘事件先交给它，未消费才走全局快捷键。

use std::cell::RefCell;

use rustmp::runtime::runtime::interaction::InteractionKey;

use crate::state::MainLazy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusKind {
    Table,
    Tree,
    Input,
    Other,
}

pub const LIST: u64 = 0x464D_1001;
pub const ARCHIVE_TREE: u64 = 0x464D_1002;
pub const SIDEBAR_TREE: u64 = 0x464D_1003;
pub const PREVIEW_TEXT: u64 = 0x464D_1004;

#[derive(Clone, Copy)]
struct Target {
    id: u64,
    kind: FocusKind,
    on_key: fn(&InteractionKey) -> bool,
}

static FOCUS: MainLazy<RefCell<Option<Target>>> = MainLazy::new(|| RefCell::new(None));

pub fn claim(id: u64, kind: FocusKind, on_key: fn(&InteractionKey) -> bool) {
    FOCUS.with(|f| *f.borrow_mut() = Some(Target { id, kind, on_key }));
}

pub fn clear() {
    FOCUS.with(|f| *f.borrow_mut() = None);
}

pub fn is(id: u64) -> bool {
    FOCUS.with(|f| f.borrow().is_some_and(|t| t.id == id))
}

pub fn kind() -> Option<FocusKind> {
    FOCUS.with(|f| f.borrow().map(|t| t.kind))
}

pub fn dispatch(key: &InteractionKey) -> bool {
    let Some(target) = FOCUS.with(|f| f.borrow().clone()) else {
        return false;
    };
    (target.on_key)(key)
}
