//! 上下文菜单 / 下拉菜单：自绘的 Win11 风格浮层。
//!
//! 不用库里的 `ContextMenu`：它把左键也当作开关，会与列表的单击选中冲突，且锚点
//! 节点 id 在重组后可能失效。菜单状态统一放在 Model 里，显隐由 stamp 驱动重组。

use std::path::{Path, PathBuf};
use std::time::Duration;

use compose::async_rt::{sleep, spawn};
use compose::layout::{
    Arrangement, Clickable, CrossAxisAlignment, DrawBuilder, Modifier, NodeRef, Policy, add_node,
    last_pointer_global, measure_text_with_measurer, node_abs_rect, viewport_size,
    with_content_scope,
};
use compose::material::{glass_spec, theme_colors};
use compose::prelude::Color;
use compose::runtime::mutable_state_of;
use compose::ui::window::Overlay;
use compose::material::widgets::GlassOrBg;

use super::theme;
use crate::fs::entry::{Category, FsEntry, SortKey};
use crate::fs::open_with::OpenWithApp;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, ViewMode};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SortAct {
    Key(SortKey),
    Asc(bool),
    FoldersFirst(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Open,
    /// 打开“选择其他应用”对话框。
    OpenWith,
    /// 直接用子菜单里选中的程序打开当前选区。
    OpenWithApp(OpenWithApp),
    OpenTab,
    OpenTerminal,
    OpenExplorer,
    Reveal,
    CopyPath,
    Cut,
    Copy,
    Paste,
    Rename,
    Delete,
    DeletePerm,
    Restore,
    EmptyTrash,
    Props,
    ComputeSize,
    QuickLook,
    NewFolder,
    NewFile,
    Sort(SortAct),
    View(ViewMode),
    Category(Category),
    ToggleHidden,
    TogglePreview,
    ToggleDark,
    Theme(usize),
    LiquidGlass(bool),
    Language(String),
    Undo,
    Redo,
    Refresh,
    SelectAll,
    Invert,
    Go,
    /// 关闭第 i 个标签页。
    CloseTab(usize),
    /// 关掉除第 i 个以外的标签页。
    CloseOthers(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct MItem {
    pub label: String,
    pub act: Act,
    pub checked: bool,
    pub enabled: bool,
    /// 右侧灰色快捷键提示。
    pub hint: &'static str,
    /// 目标路径：`None` 表示作用于当前焦点项 / 当前目录。
    pub path: Option<PathBuf>,
    /// 非空时该项是子菜单父项：悬停 / 点击展开，不触发 `act`。
    pub children: Vec<Vec<MItem>>,
}

impl MItem {
    pub fn new(label: &str, act: Act) -> Self {
        Self {
            label: label.to_string(),
            act,
            checked: false,
            enabled: true,
            hint: "",
            path: None,
            children: Vec::new(),
        }
    }

    pub fn submenu(mut self, sections: Vec<Vec<MItem>>) -> Self {
        self.children = sections;
        self
    }

    pub fn check(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }

    pub fn if_enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn hint(mut self, h: &'static str) -> Self {
        self.hint = h;
        self
    }

    pub fn at(mut self, p: Option<PathBuf>) -> Self {
        self.path = p;
        self
    }
}

const ITEM_H: f32 = 30.0;
const SEP_H: f32 = 9.0;
const GUTTER: f32 = 30.0;
const GAP: f32 = 26.0;
const PAD: f32 = 4.0;

// 固定 Overlay key；菜单状态放在 Model 里，由 stamp 触发重组。
const K_MENU: u64 = 0x464D_0010;
const K_SUBMENU: u64 = 0x464D_0011;

/// 递增令牌，让之前排队的“延时关闭子菜单”失效。
fn keep_sub() {
    state::with_model(|m| {
        m.menu.sub_close_token = m.menu.sub_close_token.wrapping_add(1);
    });
}

/// 父项 mouse leave 不立刻关子菜单：鼠标要跨过两者之间的重叠区。
fn schedule_sub_close() {
    let token = state::peek(|m| m.menu.sub_close_token);
    spawn(async move {
        sleep(Duration::from_millis(220)).await;
        let (current, open) = state::peek(|m| (m.menu.sub_close_token, m.menu.sub_open));
        if current == token && open {
            close_sub();
        }
    });
}

fn close_sub() {
    let changed = state::with_model(|m| {
        m.menu.sub_close_token = m.menu.sub_close_token.wrapping_add(1);
        if !m.menu.sub_open {
            return false;
        }
        m.menu.sub_open = false;
        m.menu.sub_rect = (0.0, 0.0, 0.0, 0.0);
        true
    });
    if changed {
        state::bump();
    }
}

fn open_sub_at(x: f32, y: f32, sections: Vec<Vec<MItem>>) {
    if sections.iter().all(|s| s.is_empty()) {
        close_sub();
        return;
    }
    state::with_model(|m| {
        m.menu.sub_close_token = m.menu.sub_close_token.wrapping_add(1);
        m.menu.sub_open = true;
        m.menu.sub_pos = (x, y);
        m.menu.sub_sections = sections;
        m.menu.sub_rect = (0.0, 0.0, 0.0, 0.0);
    });
    state::bump();
}

pub fn is_open() -> bool {
    state::menu_snapshot().open
}

pub fn close() {
    state::with_model(|m| {
        m.menu.sub_close_token = m.menu.sub_close_token.wrapping_add(1);
        m.menu.open = false;
        m.menu.sub_open = false;
        m.menu.sub_rect = (0.0, 0.0, 0.0, 0.0);
    });
    state::bump();
}

/// Esc 优先关子菜单，再关主菜单；返回是否消费了按键。
pub fn escape() -> bool {
    let snapshot = state::menu_snapshot();
    if snapshot.sub_open {
        close_sub();
        return true;
    }
    if snapshot.open {
        close();
        return true;
    }
    false
}

/// 在指定左上角打开菜单。
pub fn open_at(x: f32, y: f32, sections: Vec<Vec<MItem>>) {
    state::with_model(|m| {
        m.menu.sub_close_token = m.menu.sub_close_token.wrapping_add(1);
        m.menu.open = true;
        m.menu.pos = (x, y);
        m.menu.sections = sections;
        m.menu.sub_open = false;
        m.menu.sub_rect = (0.0, 0.0, 0.0, 0.0);
    });
    state::bump();
}

/// 在鼠标处打开（右键菜单）。
pub fn open_at_cursor(sections: Vec<Vec<MItem>>) {
    let (x, y) = last_pointer_global();
    open_at(x, y + 2.0, sections);
}

/// 在某个节点下方打开（工具栏下拉）。
pub fn open_below(node: NodeRef, sections: Vec<Vec<MItem>>) {
    let (x, y, _w, h) = node_abs_rect(node);
    open_at(x + 2.0, y + h + 2.0, sections);
}

/// 由 shell 每帧组合一次；内部用 `Overlay` 挂到浮层宿主。
pub fn menu_layer() {
    let menu = state::menu_snapshot();
    let is_open = menu.open;
    Overlay(K_MENU, is_open, move || {
        let sections = menu.sections.clone();
        let pos = menu.pos;
        Clickable(
            Modifier::new().fill_max_size().no_indication(),
            move || close(),
            move || {
                panel(pos.0, pos.1, sections.clone(), false);
            },
        );
    });

    // 每帧都组合一次；关闭时必须传 false，框架才会按 key 注销浮层。
    // 之前只在 sub_open 时调用，关掉后旧节点仍留在浮层宿主里，盖住对话框。
    let sub_pos = menu.sub_pos;
    let sub_sections = menu.sub_sections.clone();
    Overlay(K_SUBMENU, menu.sub_open && is_open, move || {
        let sub_sections = sub_sections.clone();
        panel(sub_pos.0, sub_pos.1, sub_sections, true);
    });
}

fn panel(x: f32, y: f32, sections: Vec<Vec<MItem>>, is_sub: bool) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let flat: Vec<&MItem> = sections.iter().flatten().collect();
    if flat.is_empty() {
        return;
    }
    let st = theme::body(colors.on_surface);
    let hint_st = theme::caption(colors.on_surface_variant);
    let mut label_w = 0.0f32;
    let mut hint_w = 0.0f32;
    for it in &flat {
        label_w = label_w.max(measure_text_with_measurer(&it.label, &st).0);
        if !it.hint.is_empty() {
            hint_w = hint_w.max(measure_text_with_measurer(it.hint, &hint_st).0);
        }
    }
    let seps = sections
        .iter()
        .filter(|s| !s.is_empty())
        .count()
        .saturating_sub(1);
    let w = (GUTTER + label_w + GAP + hint_w + 22.0).max(196.0);
    let h = flat.len() as f32 * ITEM_H + seps as f32 * SEP_H + PAD * 2.0;
    let (vw, vh) = viewport_size();
    let px = x.min((vw - w - 6.0).max(6.0)).max(6.0);
    let py = y.min((vh - h - 6.0).max(6.0)).max(6.0);
    if is_sub {
        state::with_model(|m| m.menu.sub_rect = (px, py, w, h));
    }

    let m = GlassOrBg(
        Modifier::new()
            .pin_at_global(px, py)
            .width(w),
        glass_spec(),
        if dark {
            Color::hex(0x2C2D30)
        } else {
            Color::hex(0xFBFBFB)
        },
        8.0,
    )
    .border(1.0, colors.outline_variant, 8.0)
        .shadow(
            6.0,
            8.0,
            Color::rgba(0.0, 0.0, 0.0, if dark { 0.28 } else { 0.10 }),
        )
        .padding_ltrb(PAD, PAD, PAD, PAD);
    let id = add_node(
        Policy::Column {
            arrangement: Arrangement::Start,
            cross: CrossAxisAlignment::Stretch,
        },
        m,
    );
    with_content_scope(id, move || {
        let mut first = true;
        for sec in &sections {
            if sec.is_empty() {
                continue;
            }
            if !first {
                sep();
            }
            first = false;
            for it in sec {
                row(it.clone(), is_sub);
            }
        }
    });
}

fn sep() {
    let colors = theme_colors();
    let id = add_node(Policy::Leaf, Modifier::new().fill_max_width().height(SEP_H));
    id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
        b.fill_rect(
            x + 10.0,
            y + (h - 1.0) * 0.5,
            (w - 20.0).max(0.0),
            1.0,
            colors.outline_variant,
        );
    }));
}

fn row(it: MItem, is_sub: bool) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let hovered = compose::runtime::remember(|| mutable_state_of(false));
    let has_children = !is_sub && it.enabled && !it.children.is_empty();
    let is_h = hovered.get() && it.enabled;
    let bg = if is_h {
        theme::hover(dark)
    } else {
        Color::TRANSPARENT
    };
    let id = add_node(
        Policy::Leaf,
        Modifier::new()
            .fill_max_width()
            .height(ITEM_H)
            .background(bg, 4.0),
    );
    let label = it.label;
    let hint = it.hint;
    let checked = it.checked;
    let enabled = it.enabled;
    let act = it.act;
    let path = it.path.clone();
    let children = it.children.clone();
    let fg = if enabled {
        colors.on_surface
    } else {
        colors.on_surface_variant.with_alpha(0.45)
    };
    let hint_c = colors.on_surface_variant;
    let mark = if enabled { theme::accent(dark) } else { fg };
    let body_st = theme::body(fg);
    let hint_st = theme::caption(hint_c);
    let act = act.clone();
    {
        let click_id = id.clone();
        let click_children = children.clone();
        let hover_id = id.clone();
        let hover_children = children.clone();
        let mut n = id.borrow_mut();
        n.on_click = if enabled {
            Some(Box::new(move || {
                if has_children {
                    let (rx, ry, rw, _rh) = node_abs_rect(click_id.clone());
                    open_sub_at(rx + rw - 4.0, ry - 4.0, click_children.clone());
                    return;
                }
                close();
                fire(act.clone(), &path);
            }))
        } else {
            None
        };
        n.hover_handler = Some(Box::new(move |e| {
            hovered.set(e);
            if !enabled {
                return;
            }
            if e && has_children {
                let (rx, ry, rw, _rh) = node_abs_rect(hover_id.clone());
                open_sub_at(rx + rw - 4.0, ry - 4.0, hover_children.clone());
            } else if e && is_sub {
                // 指针已进入子菜单：取消父项 leave 时排队的关闭。
                keep_sub();
            } else if !e && has_children {
                // 父项 leave 时用短宽限期，给鼠标跨进子菜单的时间。
                let (sx, sy, sw, sh) = state::menu_snapshot().sub_rect;
                let (mx, my) = last_pointer_global();
                if mx < sx || mx > sx + sw || my < sy || my > sy + sh {
                    schedule_sub_close();
                }
            } else if !is_sub && !has_children {
                close_sub();
            }
        }));
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            let cy = y + h * 0.5;
            if checked {
                b.line(x + 10.0, cy, x + 13.5, cy + 3.5, mark, 1.6);
                b.line(x + 13.5, cy + 3.5, x + 20.0, cy - 4.0, mark, 1.6);
            }
            b.draw_text(
                x + GUTTER,
                cy - 8.0,
                &label,
                &body_st,
                (w - GUTTER - 28.0).max(1.0),
            );
            if has_children {
                b.draw_text(x + w - 18.0, cy - 8.0, "›", &body_st, 14.0);
            } else if !hint.is_empty() {
                let (tw, _) = measure_text_with_measurer(hint, &hint_st);
                // 快捷键右对齐到菜单右缘（x 是节点绝对坐标，w 只是宽度）。
                let hx = (x + w - tw - 14.0).max(x + GUTTER + 60.0);
                b.draw_text(hx, cy - 7.0, hint, &hint_st, tw + 2.0);
            }
        }));
    }
}

/// 菜单项动作派发。
pub fn fire(act: Act, path: &Option<PathBuf>) {
    match act {
        Act::Open => {
            if let Some(e) = target_entry(path) {
                dispatch(Intent::Open {
                    path: e.path.clone(),
                    is_dir: e.is_dir,
                });
            }
        }
        Act::OpenWith => {
            let mut paths = state::selected_paths();
            if paths.is_empty() {
                paths = path.clone().into_iter().collect();
            }
            dispatch(Intent::OpenWith(paths));
        }
        Act::OpenWithApp(app) => {
            let mut paths = state::selected_paths();
            if paths.is_empty() {
                paths = path.clone().into_iter().collect();
            }
            dispatch(Intent::OpenWithApp { paths, app });
        }
        Act::OpenTab => {
            if let Some(e) = target_entry(path).filter(|e| e.is_dir) {
                dispatch(Intent::OpenInNewTab(e.path.clone()));
            }
        }
        Act::Go => {
            if let Some(p) = path {
                dispatch(Intent::Navigate(p.clone()));
            }
        }
        Act::OpenTerminal => dispatch(Intent::OpenTerminal(path.clone())),
        Act::OpenExplorer => dispatch(Intent::OpenExternal(path.clone())),
        Act::Reveal => dispatch(Intent::Reveal(path.clone())),
        Act::CopyPath => dispatch(Intent::CopyPath(path.clone())),
        Act::Cut => dispatch(Intent::CopySelection { cut: true }),
        Act::Copy => dispatch(Intent::CopySelection { cut: false }),
        Act::Paste => dispatch(Intent::Paste),
        Act::Rename => match path.as_ref().and_then(|p| state::row_of(p)) {
            Some(i) => dispatch(Intent::BeginRename(i)),
            None => dispatch(Intent::RenameFocused),
        },
        Act::Delete => dispatch(Intent::Delete { permanent: false }),
        Act::DeletePerm => dispatch(Intent::Delete { permanent: true }),
        Act::Restore => dispatch(Intent::RestoreFromBin),
        Act::EmptyTrash => dispatch(Intent::EmptyTrash),
        Act::Props => dispatch(Intent::Properties(path.clone())),
        Act::ComputeSize => {
            let paths: Vec<PathBuf> = path.clone().map(|p| vec![p]).unwrap_or_default();
            dispatch(Intent::ComputeSize(paths));
        }
        Act::QuickLook => dispatch(Intent::QuickLook),
        Act::NewFolder => dispatch(Intent::NewFolder),
        Act::NewFile => dispatch(Intent::NewFile {
            name: "新建文本文档.txt".into(),
        }),
        Act::Sort(a) => match a {
            SortAct::Key(k) => dispatch(Intent::SortBy(k)),
            SortAct::Asc(on) => dispatch(Intent::SortAscending(on)),
            SortAct::FoldersFirst(on) => dispatch(Intent::FoldersFirst(on)),
        },
        Act::View(m) => dispatch(Intent::SetViewMode(m)),
        Act::Category(c) => dispatch(Intent::SetCategory(c)),
        Act::ToggleHidden => dispatch(Intent::ToggleHidden),
        Act::TogglePreview => dispatch(Intent::TogglePreview),
        Act::ToggleDark => dispatch(Intent::ToggleDark),
        Act::Theme(id) => dispatch(Intent::SetTheme(id)),
        Act::LiquidGlass(on) => dispatch(Intent::SetLiquidGlass(on)),
        Act::Language(lang) => dispatch(Intent::SetLanguage(lang)),
        Act::Undo => dispatch(Intent::Undo),
        Act::Redo => dispatch(Intent::Redo),
        Act::Refresh => dispatch(Intent::Refresh),
        Act::SelectAll => dispatch(Intent::SelectAll),
        Act::Invert => dispatch(Intent::InvertSelection),
        Act::CloseTab(i) => dispatch(Intent::CloseTab(i)),
        Act::CloseOthers(i) => dispatch(Intent::CloseOtherTabs(i)),
    }
}

/// 菜单动作的目标条目：优先用模型里的（有大小/时间），退化到路径本身。
fn target_entry(path: &Option<PathBuf>) -> Option<FsEntry> {
    match path {
        Some(p) => state::entry_at(p.as_path()).or_else(|| Some(stub_entry(p))),
        None => state::focus_entry(),
    }
}

fn stub_entry(p: &Path) -> FsEntry {
    FsEntry {
        name: p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        path: p.to_path_buf(),
        is_dir: p.is_dir(),
        is_link: false,
        hidden: false,
        size: 0,
        mtime_ms: 0,
        created_ms: 0,
        owner: String::new(),
        permissions: String::new(),
        ext: p
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default(),
        virtual_item: false,
        virtual_type: None,
        size_known: false,
        glyph: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_clears_both_menu_levels() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        open_at(
            20.0,
            20.0,
            vec![vec![MItem {
                label: "打开方式".to_string(),
                act: Act::OpenWith,
                checked: false,
                enabled: true,
                hint: "",
                path: None,
                children: vec![vec![MItem {
                    label: "选择其他应用…".to_string(),
                    act: Act::OpenWith,
                    checked: false,
                    enabled: true,
                    hint: "",
                    path: None,
                    children: vec![],
                }]],
            }]],
        );
        open_sub_at(200.0, 20.0, vec![vec![MItem {
            label: "选择其他应用…".to_string(),
            act: Act::OpenWith,
            checked: false,
            enabled: true,
            hint: "",
            path: None,
            children: vec![],
        }]]);
        let snap = state::menu_snapshot();
        assert!(snap.open && snap.sub_open, "两级菜单都应处于打开态");

        close();
        let snap = state::menu_snapshot();
        assert!(!snap.open && !snap.sub_open, "关闭必须同时清掉两级状态");
    }
}
