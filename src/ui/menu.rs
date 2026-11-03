//! 上下文菜单 / 下拉菜单：自绘的 Win11 风格浮层。
//!
//! 不用库里的 `ContextMenu`：它把左键也当作开关，会与列表的单击选中冲突，且锚点
//! 节点 id 在重组后可能失效。这里只保留「屏幕坐标 + 项表」两份状态，用 generation
//! 计数保证重复打开也会重画。

use std::path::{Path, PathBuf};

use compose::layout::{
    Arrangement, CrossAxisAlignment, Clickable, DrawBuilder, Modifier, NodeId, Policy, add_node,
    last_pointer_global, measure_text_with_measurer, node_abs_rect, viewport_size,
    with_content_scope,
};
use compose::material::theme_colors;
use compose::prelude::Color;
use compose::runtime::{MutableState, mutableStateOf, with_rt_pub};
use compose::ui::window::{Overlay, RememberOverlayKey};

use crate::fs::entry::{Category, FsEntry, SortKey};
use crate::state::{self, ViewMode};
use super::theme;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SortAct {
    Key(SortKey),
    Asc(bool),
    FoldersFirst(bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Open,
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
    Undo,
    Redo,
    Refresh,
    SelectAll,
    Invert,
    Go,
    GoTab,
    /// 关闭第 i 个标签页。
    CloseTab(usize),
    /// 切到第 i 个标签页（标签溢出菜单）。
    ActivateTab(usize),
    /// 关掉除第 i 个以外的标签页。
    CloseOthers(usize),
}

#[derive(Clone, PartialEq)]
pub struct MItem {
    pub label: String,
    pub act: Act,
    pub checked: bool,
    pub enabled: bool,
    /// 右侧灰色快捷键提示。
    pub hint: &'static str,
    /// 目标路径：`None` 表示作用于当前焦点项 / 当前目录。
    pub path: Option<PathBuf>,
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
        }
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

thread_local! {
    static OPEN: std::cell::RefCell<Option<MutableState<bool>>> = const { std::cell::RefCell::new(None) };
    static GEN: std::cell::RefCell<Option<MutableState<u64>>> = const { std::cell::RefCell::new(None) };
    static POS: std::cell::RefCell<(f32, f32)> = const { std::cell::RefCell::new((0.0, 0.0)) };
    static SECTIONS: std::cell::RefCell<Vec<Vec<MItem>>> = const { std::cell::RefCell::new(Vec::new()) };
    static KEY: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn open_st() -> MutableState<bool> {
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let st = *o.get_or_insert_with(|| mutableStateOf(false));
        st
    })
}

fn gen_st() -> MutableState<u64> {
    GEN.with(|g| {
        let mut g = g.borrow_mut();
        let st = *g.get_or_insert_with(|| mutableStateOf(0u64));
        st
    })
}

fn key() -> u64 {
    KEY.with(|k| {
        let id = k.get().unwrap_or_else(RememberOverlayKey);
        k.set(Some(id));
        id
    })
}

pub fn is_open() -> bool {
    open_st().get()
}

pub fn close() {
    open_st().set(false);
}

/// 在指定左上角打开菜单。
pub fn open_at(x: f32, y: f32, sections: Vec<Vec<MItem>>) {
    POS.with(|p| *p.borrow_mut() = (x, y));
    SECTIONS.with(|s| *s.borrow_mut() = sections);
    let next = gen_st().get() + 1;
    gen_st().set(next);
    open_st().set(true);
}

/// 在鼠标处打开（右键菜单）。
pub fn open_at_cursor(sections: Vec<Vec<MItem>>) {
    let (x, y) = last_pointer_global();
    open_at(x, y + 2.0, sections);
}

/// 在某个节点下方打开（工具栏下拉）。
pub fn open_below(node: NodeId, sections: Vec<Vec<MItem>>) {
    let (x, y, _w, h) = node_abs_rect(node);
    open_at(x + 2.0, y + h + 2.0, sections);
}

/// 由 shell 每帧组合一次；内部用 `Overlay` 挂到浮层宿主。
pub fn menu_layer() {
    let k = key();
    let open = open_st();
    let is_open = open.get();
    let _ = gen_st().get();
    let pos = POS.with(|p| *p.borrow());
    let sections = SECTIONS.with(|s| s.borrow().clone());
    Overlay(k, is_open, move || {
        let close_st = open_st();
        let sections = sections.clone();
        Clickable(
            Modifier::new().fill_max_size().no_indication(),
            move || close_st.set(false),
            move || {
                panel(pos.0, pos.1, sections.clone());
            },
        );
    });
}

fn panel(x: f32, y: f32, sections: Vec<Vec<MItem>>) {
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
    let seps = sections.iter().filter(|s| !s.is_empty()).count().saturating_sub(1);
    let w = (GUTTER + label_w + GAP + hint_w + 22.0).max(196.0);
    let h = flat.len() as f32 * ITEM_H + seps as f32 * SEP_H + PAD * 2.0;
    let (vw, vh) = viewport_size();
    let px = x.min((vw - w - 6.0).max(6.0)).max(6.0);
    let py = y.min((vh - h - 6.0).max(6.0)).max(6.0);

    let m = Modifier::new()
        .pin_at_global(px, py)
        .width(w)
        .background(if dark { Color::hex(0x2C2D30) } else { Color::hex(0xFBFBFB) }, 8.0)
        .border(1.0, colors.outline_variant, 8.0)
        .shadow(6.0, 8.0, Color::rgba(0.0, 0.0, 0.0, if dark { 0.5 } else { 0.16 }))
        .padding_ltrb(PAD, PAD, PAD, PAD);
    let id = add_node(
        Policy::Column { arrangement: Arrangement::Start, cross: CrossAxisAlignment::Stretch },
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
                row(it.clone());
            }
        }
    });
}

fn sep() {
    let colors = theme_colors();
    let id = add_node(
        Policy::Leaf,
        Modifier::new().fill_max_width().height(SEP_H),
    );
    with_rt_pub(move |rt| {
        rt.nodes[id.index()].draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            b.fill_rect(x + 10.0, y + (h - 1.0) * 0.5, (w - 20.0).max(0.0), 1.0, colors.outline_variant);
        }));
    });
}

fn row(it: MItem) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let hovered = compose::runtime::remember(|| mutableStateOf(false));
    let is_h = hovered.get() && it.enabled;
    let bg = if is_h { theme::hover(dark) } else { Color::TRANSPARENT };
    let id = add_node(
        Policy::Leaf,
        Modifier::new().fill_max_width().height(ITEM_H).background(bg, 4.0),
    );
    let label = it.label;
    let hint = it.hint;
    let checked = it.checked;
    let enabled = it.enabled;
    let act = it.act;
    let path = it.path.clone();
    let fg = if enabled { colors.on_surface } else { colors.on_surface_variant.with_alpha(0.45) };
    let hint_c = colors.on_surface_variant;
    let mark = if enabled { theme::accent(dark) } else { fg };
    let body_st = theme::body(fg);
    let hint_st = theme::caption(hint_c);
    with_rt_pub(|rt| {
        let n = &mut rt.nodes[id.index()];
        n.on_click = Some(Box::new(move || {
            close();
            fire(act, &path);
        }));
        n.hover_handler = Some(Box::new(move |e| hovered.set(e)));
        n.draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
            let cy = y + h * 0.5;
            if checked {
                b.line(x + 10.0, cy, x + 13.5, cy + 3.5, mark, 1.6);
                b.line(x + 13.5, cy + 3.5, x + 20.0, cy - 4.0, mark, 1.6);
            }
            b.draw_text(x + GUTTER, cy - 8.0, &label, &body_st, (w - GUTTER - 8.0).max(1.0));
            if !hint.is_empty() {
                let (tw, _) = measure_text_with_measurer(hint, &hint_st);
                // 快捷键右对齐到菜单右缘（x 是节点绝对坐标，w 只是宽度）。
                let hx = (x + w - tw - 14.0).max(x + GUTTER + 60.0);
                b.draw_text(hx, cy - 7.0, hint, &hint_st, tw + 2.0);
            }
        }));
    });
}

/// 菜单项动作派发。
pub fn fire(act: Act, path: &Option<PathBuf>) {
    match act {
        Act::Open => {
            if let Some(e) = target_entry(path) {
                state::open_entry(&e);
            }
        }
        Act::OpenTab => {
            if let Some(e) = target_entry(path) {
                state::open_in_new_tab(&e);
            }
        }
        Act::Go => {
            if let Some(p) = path {
                state::navigate(p);
            }
        }
        // 带路径 = 在新标签里打开那个目录；不带 = 复制当前标签的位置。
        Act::GoTab => state::new_tab(path.clone()),
        Act::OpenTerminal => {
            let p = path.clone().unwrap_or_else(state::current_path);
            if let Err(e) = crate::fs::places::open_terminal(&p) {
                state::toast(&format!("打开终端失败：{e}"));
            }
        }
        Act::OpenExplorer => {
            let p = path.clone().unwrap_or_else(state::current_path);
            if let Err(e) = crate::fs::places::open_in_os(&p) {
                state::toast(&format!("打开失败：{e}"));
            }
        }
        Act::Reveal => {
            if let Some(p) = path {
                if let Err(e) = crate::fs::places::reveal_in_os(p) {
                    state::toast(&format!("定位失败：{e}"));
                }
            }
        }
        Act::CopyPath => {
            let p = path
                .clone()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| state::current_path().to_string_lossy().into_owned());
            if compose::platform::services::clipboard::set_text(&p).is_err() {
                state::toast("复制路径失败");
            } else {
                state::toast("已复制路径");
            }
        }
        Act::Cut => state::copy_selection(true),
        Act::Copy => state::copy_selection(false),
        Act::Paste => state::paste(),
        Act::Rename => match path.as_ref().and_then(|p| state::row_of(p)) {
            Some(i) => state::begin_rename(i),
            None => state::begin_rename(state::focus_row_index()),
        },
        Act::Delete => state::delete_selection(false),
        Act::DeletePerm => state::delete_selection(true),
        Act::Props => state::show_props(path.clone()),
        Act::ComputeSize => {
            let paths: Vec<PathBuf> = match path {
                Some(p) => vec![p.clone()],
                None => state::selected_paths(),
            };
            for p in paths {
                state::compute_size(p);
            }
        }
        Act::QuickLook => state::toggle_quick_look(),
        Act::NewFolder => state::new_folder(),
        Act::NewFile => state::new_file("新建文本文档.txt"),
        Act::Sort(a) => match a {
            SortAct::Key(k) => state::set_sort(k),
            SortAct::Asc(on) => state::set_sort_ascending(on),
            SortAct::FoldersFirst(on) => state::set_folders_first(on),
        },
        Act::View(m) => state::set_view_mode(m),
        Act::Category(c) => state::set_category(c),
        Act::ToggleHidden => state::toggle_hidden(),
        Act::TogglePreview => state::toggle_preview(),
        Act::ToggleDark => state::toggle_dark(),
        Act::Undo => state::undo(),
        Act::Redo => state::redo(),
        Act::Refresh => state::refresh(),
        Act::SelectAll => state::select_all(),
        Act::Invert => state::invert_selection(),
        Act::CloseTab(i) => state::close_tab(i),
        Act::ActivateTab(i) => state::activate_tab(i),
        Act::CloseOthers(i) => state::close_other_tabs(i),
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
        name: p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        path: p.to_path_buf(),
        is_dir: p.is_dir(),
        is_link: false,
        hidden: false,
        size: 0,
        mtime_ms: 0,
        ext: p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
        virtual_item: false,
        virtual_type: None,
        size_known: false,
        glyph: None,
    }
}
