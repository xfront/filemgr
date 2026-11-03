//! 应用状态：模型放在线程局部的 `RefCell<Model>` 里，UI 只订阅一个 `revision` 计数。
//!
//! 为什么不把 `Vec<FsEntry>` 塞进 `MutableState`：10 万条目录时每次重组都要克隆整个列表
//! （`MutableState::get()` 返回克隆），会把「永不冻结」变成「每帧拷贝几十 MB」。现在重组
//! 只 bump 一个 u64，列表按可见行下标取条目，成本与可见行数成正比。

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use compose::runtime::MutableState;

use crate::fs::entry::{Category, FsEntry, SortKey, SortSpec, matches_query, sort_indices};
use crate::fs::ops::{ConflictPolicy, OpMsg, UndoStep};
use crate::fs::places::{self, HOME_VIRTUAL, THIS_PC};
use crate::fs::scan::{self, ScanMsg};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Details,
    LargeIcons,
    MediumIcons,
    List,
}

impl ViewMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Details => "详细信息",
            Self::LargeIcons => "大图标",
            Self::MediumIcons => "中图标",
            Self::List => "列表",
        }
    }

    /// 网格视图的单元格尺寸。
    pub fn cell(self) -> (f32, f32) {
        match self {
            Self::LargeIcons => (116.0, 108.0),
            Self::MediumIcons => (96.0, 84.0),
            Self::List => (240.0, 28.0),
            Self::Details => (0.0, 0.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipKind {
    Copy,
    Cut,
}

pub fn is_home(path: &Path) -> bool {
    path.to_string_lossy() == HOME_VIRTUAL
}

pub fn is_this_pc(path: &Path) -> bool {
    let t = path.to_string_lossy();
    t == THIS_PC || t.starts_with("::{")
}

pub fn is_virtual(path: &Path) -> bool {
    is_home(path) || is_this_pc(path)
}

/// 递归搜索现场。
pub struct SearchState {
    pub token: u64,
    pub root: PathBuf,
    pub hits: Vec<FsEntry>,
    pub scanned: u64,
    pub done: bool,
}

/// 一个标签页 = 一份独立的浏览现场。
pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    pub entries: Vec<FsEntry>,
    /// 排序 + 过滤后的可见行（下标指向 `entries`）。
    pub view: Vec<usize>,
    pub loading: bool,
    pub error: Option<String>,
    pub token: u64,
    pub sort: SortSpec,
    pub view_mode: ViewMode,
    pub query: String,
    /// 「筛选器」：按类型收窄可见行。
    pub category: Category,
    pub selected: HashSet<PathBuf>,
    pub focus: Option<PathBuf>,
    /// Shift 选区锚点（view 下标）。
    pub anchor: Option<usize>,
    pub renaming: Option<usize>,
    /// 新建后还没进列表的条目：扫描结果到位时再进入行内重命名。
    pub pending_rename: Option<PathBuf>,
    pub search: Option<SearchState>,
}

impl Tab {
    fn new(id: u64, path: PathBuf) -> Self {
        Self {
            id,
            path,
            back: Vec::new(),
            forward: Vec::new(),
            entries: Vec::new(),
            view: Vec::new(),
            loading: false,
            error: None,
            token: u64::MAX,
            sort: SortSpec::default(),
            view_mode: ViewMode::Details,
            query: String::new(),
            selected: HashSet::new(),
            focus: None,
            anchor: None,
            renaming: None,
            pending_rename: None,
            category: Category::All,
            search: None,
        }
    }

    pub fn title(&self) -> String {
        if is_home(&self.path) {
            return "主页".into();
        }
        if is_this_pc(&self.path) {
            return "此电脑".into();
        }
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned());
        if name.is_empty() {
            self.path.to_string_lossy().into_owned()
        } else {
            name
        }
    }

    /// 第 i 个可见行的条目。
    pub fn row(&self, i: usize) -> Option<&FsEntry> {
        if let Some(s) = self.search.as_ref() {
            return s.hits.get(i);
        }
        self.view.get(i).and_then(|&k| self.entries.get(k))
    }

    pub fn row_count(&self) -> usize {
        match &self.search {
            Some(s) => s.hits.len(),
            None => self.view.len(),
        }
    }

    pub fn is_selected(&self, p: &Path) -> bool {
        self.selected.contains(p)
    }

    /// 可见行里第一条的位置（键盘导航起点）。
    pub fn index_of(&self, p: &Path) -> Option<usize> {
        (0..self.row_count()).find(|i| self.row(*i).is_some_and(|e| &e.path == p))
    }
}

/// 等待执行的粘贴操作（冲突对话框回答后才跑）。
#[derive(Clone)]
pub struct PendingOp {
    pub kind: ClipKind,
    pub items: Vec<PathBuf>,
    pub dest: PathBuf,
}

pub struct ConflictReq {
    pub items: Vec<(PathBuf, PathBuf)>,
    pub op: PendingOp,
}

pub struct Progress {
    pub id: u64,
    pub done: u64,
    pub total: u64,
    pub current: String,
    pub op: PendingOp,
}

pub struct Model {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub clip: Option<(ClipKind, Vec<PathBuf>)>,
    pub undo: Vec<UndoStep>,
    pub redo: Vec<UndoStep>,
    pub conflict: Option<ConflictReq>,
    pub progress: Option<Progress>,
    pub toast: Option<String>,
    pub quick_look: Option<PathBuf>,
    pub props: Option<PathBuf>,
    /// Shift+Delete 等待确认的永久删除请求。
    pub purge: Option<Vec<PathBuf>>,
    pub show_hidden: bool,
    pub show_preview: bool,
    pub dark: bool,
    pub address_edit: bool,
    pub address_text: String,
    pub recent: Vec<PathBuf>,
    pub next_id: u64,
}

impl Model {
    fn new() -> Self {
        let first = START_PATH.get().cloned().unwrap_or_else(|| PathBuf::from(HOME_VIRTUAL));
        let mut tab = Tab::new(1, first.clone());
        if is_home(&first) {
            tab.entries = places::home_entries();
            tab.view = (0..tab.entries.len()).collect();
        } else if is_this_pc(&first) {
            tab.entries = places::volume_entries();
            tab.view = (0..tab.entries.len()).collect();
        } else {
            tab.loading = true;
            tab.token = scan::start_scan(tab.id, &first);
        }
        Self {
            tabs: vec![tab],
            active: 0,
            clip: None,
            undo: Vec::new(),
            redo: Vec::new(),
            conflict: None,
            progress: None,
            toast: None,
            quick_look: None,
            props: None,
            purge: None,
            show_hidden: false,
            show_preview: false,
            dark: false,
            address_edit: false,
            address_text: first.to_string_lossy().into_owned(),
            recent: Vec::new(),
            next_id: 2,
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len() - 1)]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        let i = self.active.min(self.tabs.len() - 1);
        &mut self.tabs[i]
    }
}

/// 启动目录：`filemgr <路径>` 写入，建模型时读一次。
static START_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_start_path(p: PathBuf) {
    let _ = START_PATH.set(p);
}

thread_local! {
    static MODEL: RefCell<Model> = RefCell::new(Model::new());
    static REV: RefCell<Option<MutableState<u64>>> = const { RefCell::new(None) };
    static DARK: RefCell<Option<MutableState<bool>>> = const { RefCell::new(None) };
    static RENAME: RefCell<Option<MutableState<String>>> = const { RefCell::new(None) };
    static SEARCH: RefCell<Option<MutableState<String>>> = const { RefCell::new(None) };
    static ADDRESS: RefCell<Option<MutableState<String>>> = const { RefCell::new(None) };
    /// 上一次从搜索框读到的文本，用来区分「用户敲了框」和「模型换了 query」。
    static SEARCH_LAST: RefCell<String> = const { RefCell::new(String::new()) };
    /// 上次从搜索框推入模型的文本：用来区分「用户改了框」与「模型改了 query」。
    static SEARCH_PUSHED: RefCell<String> = const { RefCell::new(String::new()) };
    /// 需要抢一次键盘焦点的编辑框（引擎只在点击时聚焦文本框，键盘入口得自己补）。
    static FOCUS_REQUEST: Cell<Option<Field>> = const { Cell::new(None) };
}

/// 应用里能被键盘入口打开的文本框。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Rename,
    Address,
}

/// 请求 `kind` 对应的编辑框在下一帧抢焦点。
pub fn request_field_focus(kind: Field) {
    FOCUS_REQUEST.with(|c| c.set(Some(kind)));
}

/// 取出并清除抢焦点请求：只在编辑框出现的首帧返回一次 true，
/// 否则每次重组都会全选并吞掉用户已经敲进去的字符。
pub fn take_field_focus(kind: Field) -> bool {
    FOCUS_REQUEST.with(|c| {
        if c.get() == Some(kind) {
            c.set(None);
            true
        } else {
            false
        }
    })
}

/// 地址栏编辑框的文本状态：平台输入框（聚焦时）和快捷键手动编辑（未聚焦时）写同一个状态。
pub fn address_state() -> MutableState<String> {
    ADDRESS.with(|a| {
        let mut a = a.borrow_mut();
        let st = *a.get_or_insert_with(|| {
            compose::runtime::mutableStateOf(peek(|m| m.address_text.clone()))
        });
        st
    })
}

/// 搜索框状态（与活动标签的 `query` 双向对齐，见 `sync_search`）。
pub fn search_state() -> MutableState<String> {
    SEARCH.with(|s| {
        let mut s = s.borrow_mut();
        let st = *s.get_or_insert_with(|| compose::runtime::mutableStateOf(String::new()));
        st
    })
}

/// 每帧对齐搜索框与当前标签的过滤词。
fn sync_search() -> bool {
    let cur = search_state().read_clone();
    let last = SEARCH_LAST.with(|c| c.borrow().clone());
    let model = peek(|m| m.tab().query.clone());
    if cur != last {
        SEARCH_LAST.with(|c| *c.borrow_mut() = cur.clone());
        if cur != model {
            set_query(cur);
            return true;
        }
    } else if model != cur {
        search_state().set(model.clone());
        SEARCH_LAST.with(|c| *c.borrow_mut() = model);
    }
    false
}

/// 登记对 `revision` 的读取依赖（在组合作用域里调用）。
pub fn revision_state() -> MutableState<u64> {
    REV.with(|r| {
        let mut r = r.borrow_mut();
        let st = r.get_or_insert_with(|| compose::runtime::mutableStateOf(0u64));
        *st
    })
}

/// 暗色开关单独做成可观察状态：`App::content()` 读它，切换时整个主题子树才会重组
/// （`revision` 只被外壳子树读，不足以换肤）。
pub fn dark_state() -> MutableState<bool> {
    DARK.with(|d| {
        let mut d = d.borrow_mut();
        let st = d.get_or_insert_with(|| compose::runtime::mutableStateOf(peek(|m| m.dark)));
        *st
    })
}

/// 数据变了：让读到 revision 的组合域重算。
pub fn bump() {
    REV.with(|r| {
        if let Some(st) = *r.borrow() {
            st.set(st.get() + 1);
        }
    });
}

pub fn with_model<R>(f: impl FnOnce(&mut Model) -> R) -> R {
    MODEL.with(|m| f(&mut m.borrow_mut()))
}

pub fn peek<R>(f: impl FnOnce(&Model) -> R) -> R {
    MODEL.with(|m| f(&m.borrow()))
}

/// 把 tab 切到 `path`：清空现场、按需后台扫描。`history` 决定是否记录前进/后退。
fn load_tab(tab: &mut Tab, path: PathBuf, keep_history: bool) {
    if keep_history && tab.path != path {
        tab.back.push(tab.path.clone());
        if tab.back.len() > 250 {
            tab.back.remove(0);
        }
        tab.forward.clear();
    }
    tab.path = path;
    tab.entries.clear();
    tab.view.clear();
    tab.selected.clear();
    tab.focus = None;
    tab.anchor = None;
    tab.renaming = None;
    tab.pending_rename = None;
    tab.error = None;
    tab.query.clear();
    tab.search = None;
    if is_home(&tab.path) {
        tab.entries = places::home_entries();
        tab.view = (0..tab.entries.len()).collect();
        tab.loading = false;
        tab.token = u64::MAX;
    } else if is_this_pc(&tab.path) {
        tab.entries = places::volume_entries();
        tab.view = (0..tab.entries.len()).collect();
        tab.loading = false;
        tab.token = u64::MAX;
    } else {
        tab.loading = true;
        tab.token = scan::start_scan(tab.id, &tab.path);
    }
}

// ══════════════════════════════ 导航 ══════════════════════════════

pub fn navigate(path: &Path) {
    let path = path.to_path_buf();
    with_model(|m| {
        load_tab(m.tab_mut(), path.clone(), true);
        m.address_text = path.to_string_lossy().into_owned();
        m.address_edit = false;
        m.recent.retain(|p| *p != path);
        m.recent.insert(0, path.clone());
        m.recent.truncate(12);
    });
    bump();
}

pub fn back() {
    let prev = with_model(|m| {
        let tab = m.tab_mut();
        tab.back.pop()
    });
    let Some(prev) = prev else { return };
    with_model(|m| {
        let tab = m.tab_mut();
        let cur = std::mem::replace(&mut tab.path, prev.clone());
        tab.forward.push(cur);
        load_tab_no_history(tab, prev.clone());
        m.address_text = prev.to_string_lossy().into_owned();
    });
    bump();
}

pub fn forward() {
    let next = with_model(|m| m.tab_mut().forward.pop());
    let Some(next) = next else { return };
    with_model(|m| {
        let tab = m.tab_mut();
        let cur = std::mem::replace(&mut tab.path, next.clone());
        tab.back.push(cur);
        load_tab_no_history(tab, next.clone());
        m.address_text = next.to_string_lossy().into_owned();
    });
    bump();
}

/// 标签页换内容或被关掉时，停掉它还在跑的递归搜索：结果已经没人收了。
fn stop_search(tab: &Tab) {
    if let Some(s) = &tab.search {
        if !s.done {
            scan::cancel_search(s.token);
        }
    }
}

fn load_tab_no_history(tab: &mut Tab, path: PathBuf) {
    stop_search(tab);
    let back = std::mem::take(&mut tab.back);
    let fwd = std::mem::take(&mut tab.forward);
    let mode = tab.view_mode;
    let sort = tab.sort;
    *tab = Tab::new(tab.id, path);
    tab.back = back;
    tab.forward = fwd;
    tab.view_mode = mode;
    tab.sort = sort;
    if is_home(&tab.path) {
        tab.entries = places::home_entries();
        tab.view = (0..tab.entries.len()).collect();
        tab.loading = false;
    } else if is_this_pc(&tab.path) {
        tab.entries = places::volume_entries();
        tab.view = (0..tab.entries.len()).collect();
        tab.loading = false;
    } else {
        tab.loading = true;
        tab.token = scan::start_scan(tab.id, &tab.path);
    }
}

pub fn up() {
    let cur = peek(|m| m.tab().path.clone());    if is_home(&cur) || is_this_pc(&cur) {
        return;
    }
    if let Some(p) = places::parent_dir(&cur) {
        navigate(&p);
    }
}

pub fn refresh() {
    with_model(|m| {
        let path = m.tab().path.clone();
        load_tab_no_history(m.tab_mut(), path);
    });
    bump();
}

pub fn new_tab(path: Option<PathBuf>) {
    with_model(|m| {
        let p = path.unwrap_or_else(|| m.tab().path.clone());
        let id = m.next_id;
        m.next_id += 1;
        let mut tab = Tab::new(id, p.clone());
        if is_home(&p) {
            tab.entries = places::home_entries();
            tab.view = (0..tab.entries.len()).collect();
        } else if is_this_pc(&p) {
            tab.entries = places::volume_entries();
            tab.view = (0..tab.entries.len()).collect();
        } else {
            tab.loading = true;
            tab.token = scan::start_scan(id, &p);
        }
        m.tabs.push(tab);
        m.active = m.tabs.len() - 1;
        m.address_text = p.to_string_lossy().into_owned();
    });
    bump();
}

pub fn close_tab(i: usize) {
    with_model(|m| {
        if m.tabs.len() <= 1 || i >= m.tabs.len() {
            return;
        }
        stop_search(&m.tabs[i]);
        m.tabs.remove(i);
        if m.active >= m.tabs.len() {
            m.active = m.tabs.len() - 1;
        }
        m.address_text = m.tab().path.to_string_lossy().into_owned();
    });
    bump();
}

/// 只保留 `i` 这一个标签页。
pub fn close_other_tabs(i: usize) {
    with_model(|m| {
        if m.tabs.len() <= 1 || i >= m.tabs.len() {
            return;
        }
        for (k, t) in m.tabs.iter().enumerate() {
            if k != i {
                stop_search(t);
            }
        }
        let keep = m.tabs.remove(i);
        m.tabs = vec![keep];
        m.active = 0;
        m.address_text = m.tab().path.to_string_lossy().into_owned();
    });
    bump();
}

pub fn tab_path(i: usize) -> Option<PathBuf> {
    peek(|m| m.tabs.get(i).map(|t| t.path.clone()))
}

pub fn activate_tab(i: usize) {
    with_model(|m| {
        if i < m.tabs.len() {
            m.active = i;
            m.address_text = m.tab().path.to_string_lossy().into_owned();
            m.address_edit = false;
        }
    });
    bump();
}

pub fn move_tab(from: usize, to: usize) {
    with_model(|m| {
        if from >= m.tabs.len() || to >= m.tabs.len() || from == to {
            return;
        }
        let t = m.tabs.remove(from);
        m.tabs.insert(to, t);
        m.active = to;
    });
    bump();
}

// ══════════════════════════════ 列表状态 ══════════════════════════════

pub fn set_sort(key: SortKey) {
    with_model(|m| {
        let tab = m.tab_mut();
        tab.sort.asc = if tab.sort.key == key { !tab.sort.asc } else { true };
        tab.sort.key = key;
    });
    rebuild_view();
}

pub fn set_folders_first(on: bool) {
    with_model(|m| m.tab_mut().sort.folders_first = on);
    rebuild_view();
}

pub fn set_view_mode(mode: ViewMode) {
    with_model(|m| m.tab_mut().view_mode = mode);
    bump();
}

pub fn set_query(q: String) {
    with_model(|m| {
        let tab = m.tab_mut();
        tab.query = q.clone();
        if q.is_empty() {
            tab.search = None;
        }
    });
    rebuild_view();
}

/// 搜索框回车：当前目录递归搜索（后台线程，可被下一次导航取代）。
pub fn search_recursive(pattern: String) {
    let root = peek(|m| m.tab().path.clone());
    if is_virtual(&root) {
        return;
    }
    let token = scan::start_search(root.clone(), pattern.clone());
    with_model(|m| {
        let tab = m.tab_mut();
        tab.search = Some(SearchState {
            token,
            root,
            hits: Vec::new(),
            scanned: 0,
            done: false,
        });
        tab.query = pattern;
        tab.selected.clear();
    });
    bump();
}

/// 按当前 query + sort 重建可见行。
pub fn rebuild_view() {
    with_model(|m| {
        let tab = m.tab_mut();
        rebuild_in(tab);
    });
    bump();
}

fn rebuild_in(tab: &mut Tab) {
    if tab.search.is_some() {
        return;
    }
    let q = tab.query.clone();
    let cat = tab.category;
    let mut idx: Vec<usize> = (0..tab.entries.len())
        .filter(|&i| (q.is_empty() || matches_query(&tab.entries[i], &q)) && cat.accepts(&tab.entries[i]))
        .collect();
    sort_indices(&mut idx, &tab.entries, tab.sort);
    tab.view = idx;
}

/// 「筛选器」：全部 / 文件夹 / 文档 / 图片 …
pub fn set_category(c: Category) {
    with_model(|m| m.tab_mut().category = c);
    rebuild_view();
}

pub fn category() -> Category {
    peek(|m| m.tab().category)
}

pub fn set_sort_ascending(on: bool) {
    with_model(|m| m.tab_mut().sort.asc = on);
    rebuild_view();
}

// ══════════════════════════════ 选择 ══════════════════════════════

pub fn clear_selection() {
    with_model(|m| {
        let tab = m.tab_mut();
        tab.selected.clear();
        tab.anchor = None;
    });
    bump();
}

pub fn select_row(i: usize, ctrl: bool, shift: bool) {
    with_model(|m| {
        let tab = m.tab_mut();
        let Some(entry) = tab.row(i).cloned() else { return };
        let count = tab.row_count();
        if shift {
            let anchor = tab.anchor.unwrap_or(i);
            let (lo, hi) = (anchor.min(i), anchor.max(i));
            if !ctrl {
                tab.selected.clear();
            }
            for k in lo..=hi.min(count.saturating_sub(1)) {
                if let Some(e) = tab.row(k) {
                    tab.selected.insert(e.path.clone());
                }
            }
        } else if ctrl {
            if !tab.selected.remove(&entry.path) {
                tab.selected.insert(entry.path.clone());
            }
            tab.anchor = Some(i);
        } else {
            tab.selected.clear();
            tab.selected.insert(entry.path.clone());
            tab.anchor = Some(i);
        }
        tab.focus = Some(entry.path);
    });
    bump();
}

/// 橡皮筋框选：选区整体换成 `paths`；按住 Ctrl 时并入原选区。
pub fn marquee_select(paths: Vec<PathBuf>, add: bool) {
    with_model(|m| {
        let tab = m.tab_mut();
        if !add {
            tab.selected.clear();
        }
        for p in paths {
            tab.selected.insert(p);
        }
        tab.anchor = tab.selected.iter().next().and_then(|p| tab.index_of(p));
    });
    bump();
}

/// 键盘上下移动焦点；`extend` = Shift+方向键扩选。
pub fn move_focus(delta: i32, extend: bool, page: bool) {
    with_model(|m| {
        let step = if page { delta * 10 } else { delta };
        let tab = m.tab_mut();
        let count = tab.row_count();
        if count == 0 {
            return;
        }
        let cur = tab
            .focus
            .as_ref()
            .and_then(|p| tab.index_of(p))
            .unwrap_or(if step > 0 { 0 } else { count - 1 });
        let next = (cur as i32 + step).clamp(0, count as i32 - 1) as usize;
        let Some(entry) = tab.row(next).cloned() else { return };
        if extend {
            tab.selected.insert(entry.path.clone());
        } else {
            tab.selected.clear();
            tab.selected.insert(entry.path.clone());
            tab.anchor = Some(next);
        }
        tab.focus = Some(entry.path);
    });
    bump();
}

/// 输入字母时跳到以该字母开头的下一项（资源管理器的 type-ahead）。
pub fn type_ahead(ch: char) {
    with_model(|m| {
        let tab = m.tab_mut();
        let count = tab.row_count();
        if count == 0 {
            return;
        }
        let start = tab.focus.as_ref().and_then(|p| tab.index_of(p)).unwrap_or(0);
        let names: Vec<String> = (0..count).filter_map(|i| tab.row(i).map(|e| e.name.clone())).collect();
        for off in 1..=count {
            let i = (start + off) % count;
            if names[i].to_lowercase().starts_with(&ch.to_lowercase().to_string()) {
                let p = tab.row(i).map(|e| e.path.clone());
                if let Some(p) = p {
                    tab.selected.clear();
                    tab.selected.insert(p.clone());
                    tab.focus = Some(p);
                    tab.anchor = Some(i);
                }
                return;
            }
        }
    });
    bump();
}

pub fn selected_paths() -> Vec<PathBuf> {
    peek(|m| {
        let tab = m.tab();
        (0..tab.row_count())
            .filter_map(|i| tab.row(i))
            .filter(|e| tab.selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect()
    })
}

pub fn focus_entry() -> Option<FsEntry> {
    peek(|m| {
        let tab = m.tab();
        let f = tab.focus.as_ref()?;
        (0..tab.row_count()).filter_map(|i| tab.row(i)).find(|e| &e.path == f).cloned()
    })
}

// ══════════════════════════════ 文件操作 ══════════════════════════════

pub fn begin_rename(row: usize) {
    let name = peek(|m| m.tab().row(row).map(|e| e.name.clone()));
    with_model(|m| m.tab_mut().renaming = Some(row));
    if let Some(n) = name {
        rename_text().set(n);
    }
    // 编辑框只在出现的那一帧抢一次焦点和全选，否则每次重组都会吞掉用户已输入的字符。
    request_field_focus(Field::Rename);
    bump();
}

/// 行内重命名编辑框的内容（一个全局字段，同时只有一行在改名）。
pub fn rename_text() -> MutableState<String> {
    RENAME.with(|r| {
        let mut r = r.borrow_mut();
        let st = *r.get_or_insert_with(|| compose::runtime::mutableStateOf(String::new()));
        st
    })
}

pub fn cancel_rename() {
    with_model(|m| m.tab_mut().renaming = None);
    // 编辑框随重组消失，平台焦点不会自动释放，不 blur 的话之后所有快捷键都被输入路由吞掉。
    compose::input_router::blur();
    bump();
}

pub fn commit_rename(row: usize, new_name: String) {
    let old = with_model(|m| {
        let tab = m.tab_mut();
        tab.renaming = None;
        compose::input_router::blur();
        let e = tab.row(row).cloned()?;
        if new_name.is_empty() || new_name == e.name {
            return None;
        }
        Some((e.path, e.name))
    });
    let Some((path, prev)) = old else {
        bump();
        return;
    };
    // Win11 默认隐藏扩展名：编辑框全选后直接敲新名会连扩展名一起替掉，
    // 这里补回原来的后缀，避免改完变成「未知类型」。点文件（.gitignore）不补。
    let new_name = match prev.rsplit_once('.') {
        Some((_, ext)) if !prev.starts_with('.') && !new_name.contains('.') => {
            format!("{new_name}.{ext}")
        }
        _ => new_name,
    };
    if new_name == prev {
        bump();
        return;
    }
    match crate::fs::ops::rename(&path, &new_name) {
        Ok(to) => {
            with_model(|m| {
                m.undo.push(UndoStep::Renames(vec![(path.clone(), to.clone())]));
                m.redo.clear();
            });
            refresh();
        }
        Err(e) => toast(&format!("重命名失败：{e}")),
    }
    bump();
}

pub fn copy_selection(cut: bool) {
    let paths = selected_paths();
    if paths.is_empty() {
        return;
    }
    with_model(|m| {
        m.clip = Some((if cut { ClipKind::Cut } else { ClipKind::Copy }, paths.clone()));
    });
    // 同步写进系统剪贴板，便于与其它应用互拷（外部只认文本路径列表）。
    let text = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\r\n");
    let _ = compose::platform::services::clipboard::set_text(&text);
    toast(if cut { "已剪切" } else { "已复制" });
    bump();
}

pub fn has_clipboard() -> bool {
    peek(|m| m.clip.is_some())
}

pub fn paste() {
    let req = with_model(|m| {
        let (kind, items) = m.clip.clone()?;
        let tab = m.tab();
        if tab.search.is_some() || is_virtual(&tab.path) {
            return None;
        }
        Some(PendingOp {
            kind,
            items,
            dest: tab.path.clone(),
        })
    });
    let Some(op) = req else { return };
    let conflicts = crate::fs::ops::conflicts(&op.items, &op.dest);
    if conflicts.is_empty() {
        run_op(&op, ConflictPolicy::KeepBoth);
    } else {
        with_model(|m| m.conflict = Some(ConflictReq { items: conflicts, op }));
        bump();
    }
}

fn run_op(op: &PendingOp, policy: ConflictPolicy) {
    let id = match op.kind {
        ClipKind::Copy => crate::fs::ops::start_copy(op.items.clone(), op.dest.clone(), policy),
        ClipKind::Cut => crate::fs::ops::start_move(op.items.clone(), op.dest.clone(), policy),
    };
    with_model(|m| {
        m.conflict = None;
        m.progress = Some(Progress {
            id,
            done: 0,
            total: 0,
            current: String::new(),
            op: op.clone(),
        });
    });
    bump();
}

pub fn resolve_conflict(policy: ConflictPolicy) {
    let op = with_model(|m| m.conflict.take().map(|c| c.op));
    let Some(op) = op else { return };
    run_op(&op, policy);
}

pub fn cancel_conflict() {
    with_model(|m| m.conflict = None);
    bump();
}

pub fn delete_selection(permanent: bool) {
    let paths = selected_paths();
    if paths.is_empty() {
        return;
    }
    if permanent {
        // 永久删除不可撤销，先确认（与资源管理器的 Shift+Delete 一致）。
        ask_purge(paths);
        return;
    }
    let n = paths.len();
    let res = crate::fs::ops::delete_to_recycle_bin(&paths);
    match res {
        Ok(_) => {
            toast(&format!("已删除 {n} 项"));
            refresh();
        }
        Err(e) => toast(&format!("删除失败：{e}")),
    }
    bump();
}

pub fn new_folder() {
    let dir = peek(|m| m.tab().path.clone());
    if is_virtual(&dir) {
        return;
    }
    match crate::fs::ops::create_folder(&dir, "新建文件夹") {
        Ok(p) => {
            with_model(|m| {
                m.undo.push(UndoStep::Creates(vec![(p.clone(), true)]));
                m.redo.clear();
            });
            refresh();
            // 新条目要等后台扫描回来才在列表里，这里只登记，由 pump 在结果到位时开启重命名。
            with_model(|m| {
                let tab = m.tab_mut();
                tab.pending_rename = Some(p.clone());
                tab.focus = Some(p.clone());
            });
            bump();
        }
        Err(e) => toast(&format!("新建失败：{e}")),
    }
}

pub fn new_file(name: &str) {
    let dir = peek(|m| m.tab().path.clone());
    if is_virtual(&dir) {
        return;
    }
    match crate::fs::ops::create_file(&dir, name) {
        Ok(p) => {
            with_model(|m| {
                m.undo.push(UndoStep::Creates(vec![(p, false)]));
                m.redo.clear();
            });
            refresh();
        }
        Err(e) => toast(&format!("新建失败：{e}")),
    }
    bump();
}

pub fn open_entry(e: &FsEntry) {
    if e.is_dir {
        navigate(&e.path);
    } else if let Err(err) = places::open_in_os(&e.path) {
        toast(&format!("无法打开：{err}"));
    }
}

pub fn open_in_new_tab(e: &FsEntry) {
    if e.is_dir {
        new_tab(Some(e.path.clone()));
    }
}

fn apply_step(step: &UndoStep, forward: bool) {
    match step.apply(forward) {
        Ok(n) => {
            toast(&format!("{}（{n} 项）", if forward { "已重做" } else { "已撤销" }));
            refresh();
        }
        Err(e) => toast(&format!("{}失败：{e}", if forward { "重做" } else { "撤销" })),
    }
    bump();
}

pub fn undo() {
    let step = with_model(|m| m.undo.pop());
    let Some(step) = step else {
        toast("没有可撤销的操作");
        return;
    };
    with_model(|m| m.redo.push(step.clone()));
    apply_step(&step, false);
}

pub fn redo() {
    let step = with_model(|m| m.redo.pop());
    let Some(step) = step else {
        toast("没有可重做的操作");
        return;
    };
    with_model(|m| m.undo.push(step.clone()));
    apply_step(&step, true);
}

pub fn can_undo() -> bool {
    peek(|m| !m.undo.is_empty())
}

pub fn can_redo() -> bool {
    peek(|m| !m.redo.is_empty())
}

/// 提示气泡的代次：新提示会让旧定时器失效，避免旧定时器抹掉新提示。
static TOAST_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn toast(msg: &str) {
    use std::sync::atomic::Ordering::Relaxed;
    let generation = TOAST_GEN.fetch_add(1, Relaxed) + 1;
    with_model(|m| m.toast = Some(msg.to_string()));
    bump();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(2800));
        compose::runtime::post_to_main(move || {
            if TOAST_GEN.load(Relaxed) == generation {
                with_model(|m| m.toast = None);
                bump();
            }
        });
    });
}

pub fn dismiss_toast() {
    TOAST_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    with_model(|m| m.toast = None);
    bump();
}

pub fn toggle_hidden() {
    with_model(|m| {
        m.show_hidden = !m.show_hidden;
        scan::set_show_hidden(m.show_hidden);
    });
    refresh();
}

pub fn toggle_preview() {
    with_model(|m| m.show_preview = !m.show_preview);
    bump();
}

pub fn toggle_dark() {
    let on = with_model(|m| {
        m.dark = !m.dark;
        m.dark
    });
    dark_state().set(on);
    bump();
}

pub fn toggle_quick_look() {
    with_model(|m| {
        if m.quick_look.is_some() {
            m.quick_look = None;
            return;
        }
        let tab = m.tab();
        let path = tab
            .focus
            .clone()
            .or_else(|| tab.selected.iter().next().cloned())
            .or_else(|| tab.row(0).map(|e| e.path.clone()));
        m.quick_look = path.filter(|p| p.exists());
    });
    bump();
}

pub fn show_props(path: Option<PathBuf>) {
    with_model(|m| {
        let tab = m.tab();
        let target = path
            .or_else(|| tab.focus.clone())
            .or_else(|| tab.selected.iter().next().cloned())
            .unwrap_or_else(|| tab.path.clone());
        m.props = Some(target);
    });
    bump();
}

/// Esc 逐层退出：浮层 → 地址栏编辑 → 搜索词 → 右键菜单。返回是否消费。
pub fn escape() -> bool {
    with_model(|m| {
        if m.quick_look.is_some() || m.props.is_some() || m.conflict.is_some() {
            m.quick_look = None;
            m.props = None;
            m.conflict = None;
            return true;
        }
        if m.address_edit {
            m.address_edit = false;
            return true;
        }
        if !m.tab().query.is_empty() {
            let tab = m.tab_mut();
            tab.query.clear();
            tab.search = None;
            rebuild_in(tab);
            return true;
        }
        false
    })
}

pub fn compute_size(path: PathBuf) {
    scan::start_dir_size(path);
    toast("正在计算大小…");
}

// ══════════════════════════════ 后台消息回收 ══════════════════════════════

/// 客户区尺寸相对上一帧是否变了。
///
/// 帧驱动跑在任何窗口上下文之外，`viewport_size()` 在那里只会拿到兜底的 800×600，
/// 所以只能自己问系统。只做「变没变」的判定，不需要 DPI 换算。
#[cfg(windows)]
fn client_size_changed() -> bool {
    use std::cell::Cell;
    thread_local! {
        static HWND: Cell<isize> = const { Cell::new(-1) };
        static LAST: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    }
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetClientRect};
    let hwnd = HWND.with(|c| {
        let mut h = c.get();
        if h < 0 {
            let mut title: Vec<u16> = "文件管理器"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            h = unsafe { FindWindowW(std::ptr::null(), title.as_mut_ptr()) } as isize;
            // 没找到时保持「未查」，下一帧再试：窗口可能还没建好。
            if h != 0 {
                c.set(h);
            }
        }
        h
    });
    if hwnd <= 0 {
        return false;
    }
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(hwnd as windows_sys::Win32::Foundation::HWND, &mut rc) };
    let now = (rc.right - rc.left, rc.bottom - rc.top);
    LAST.with(|c| {
        let old = c.get();
        c.set(now);
        old != now && old != (0, 0)
    })
}

#[cfg(not(windows))]
fn client_size_changed() -> bool {
    false
}

/// 每帧调用：吸收扫描与操作结果，必要时 bump。
pub fn pump() {
    let mut changed = false;
    for msg in scan::drain() {
        match msg {
            ScanMsg::Chunk {
                token,
                path,
                entries,
                done,
                error,
            } => {
                let hit = with_model(|m| {
                    let mut touched = false;
                    for tab in &mut m.tabs {
                        if tab.token != token || tab.path != path {
                            continue;
                        }
                        tab.entries.extend(entries.iter().cloned());
                        rebuild_in(tab);
                        if let Some(p) = tab.pending_rename.clone() {
                            if let Some(i) = tab.index_of(&p) {
                                let name = tab.row(i).map(|e| e.name.clone());
                                tab.renaming = Some(i);
                                tab.pending_rename = None;
                                request_field_focus(Field::Rename);
                                // 编辑框要有初始名字（begin_rename 才会写），新建路径走的是这里。
                                if let Some(n) = name {
                                    rename_text().set(n);
                                }
                            }
                        }
                        if done {
                            tab.loading = false;
                            tab.error = error.clone();
                            // 焦点落在第一项，键盘导航与预览面板有初始目标。
                            if tab.focus.is_none() {
                                tab.focus = tab.row(0).map(|e| e.path.clone());
                            }
                        }
                        touched = true;
                    }
                    touched
                });
                if hit {
                    changed = true;
                }
            }
            ScanMsg::DirSize { path, size } => {
                with_model(|m| {
                    for tab in &mut m.tabs {
                        if let Some(e) = tab.entries.iter_mut().find(|e| e.path == path) {
                            e.size = size;
                            e.size_known = true;
                        }
                    }
                });
                changed = true;
            }
            ScanMsg::Search {
                token,
                hits,
                done,
                scanned,
            } => {
                with_model(|m| {
                    // 按 token 找归属标签页：切到别的标签页后，后台搜索仍应继续累积结果。
                    for tab in &mut m.tabs {
                        if let Some(s) = tab.search.as_mut() {
                            if s.token == token {
                                s.hits.extend(hits.iter().cloned());
                                s.scanned = scanned;
                                s.done = done;
                                changed = true;
                            }
                        }
                    }
                });
            }
        }
    }
    if changed {
        // 增量到达时保持可见行同步（未排序，结束后整体排序）。
        with_model(|m| {
            for tab in &mut m.tabs {
                if tab.loading {
                    rebuild_in(tab);
                }
            }
        });
    }

    for msg in crate::fs::ops::drain() {
        match msg {
            OpMsg::Progress {
                id,
                done_bytes,
                total_bytes,
                current,
            } => with_model(|m| {
                if let Some(p) = m.progress.as_mut() {
                    if p.id == id {
                        p.done = done_bytes;
                        p.total = total_bytes;
                        p.current = current;
                        changed = true;
                    }
                }
            }),
            OpMsg::Finished { id, ok, errors } => {
                let op = with_model(|m| {
                    let op = m.progress.as_ref().filter(|p| p.id == id).map(|p| p.op.clone());
                    if op.is_some() {
                        m.progress = None;
                    }
                    op
                });
                let Some(op) = op else { continue };
                let step = match op.kind {
                    ClipKind::Copy => UndoStep::Copies(
                        op.items
                            .iter()
                            .map(|p| {
                                (
                                    p.clone(),
                                    op.dest.join(p.file_name().unwrap_or_default()),
                                )
                            })
                            .collect(),
                    ),
                    ClipKind::Cut => UndoStep::Moves(
                        op.items
                            .iter()
                            .map(|p| {
                                (
                                    p.clone(),
                                    op.dest.join(p.file_name().unwrap_or_default()),
                                )
                            })
                            .collect(),
                    ),
                };
                let msg = if errors.is_empty() {
                    format!("完成 {ok} 项")
                } else {
                    format!("完成 {ok} 项，{} 项失败：{}", errors.len(), errors[0])
                };
                with_model(|m| {
                    m.undo.push(step);
                    m.redo.clear();
                });
                // 走 toast() 而不是直接改字段：只有它会排定时器，否则横幅永不消失。
                toast(&msg);
                refresh();
                changed = true;
            }
        }
    }
    if sync_search() {
        changed = true;
    }
    // 地址栏文本：非编辑态以模型为准（导航后把路径回填到输入框状态）。
    let (editing, model_addr) = peek(|m| (m.address_edit, m.address_text.clone()));
    if !editing {
        let st = address_state();
        if st.read_clone() != model_addr {
            st.set(model_addr);
        }
    }
    sync_preview_meta();
    // 改窗口尺寸只会触发重排、不会触发重组：面包屑折叠、列宽这类「组合期按视口算出来
    // 的分支」会停在旧尺寸上（表现为面包屑压到搜索框底下）。
    // 必须走 post_to_main：帧驱动里的 bump 会在「视口还没更新」的这一刻就被排空重组，
    // 读到的还是上一帧的尺寸；主线程任务在 render_inner 里、视口注入之后才执行。
    if client_size_changed() {
        compose::runtime::post_to_main(bump);
    }
    if changed {
        bump();
    }
    if peek(|m| m.tab().loading || m.tab().search.as_ref().is_some_and(|s| !s.done)) {
        compose::async_rt::wake_main();
    }
}

// ══════════════════════════ UI 只读快照 ══════════════════════════
//
// UI 组合期只取需要的一小块（一行文本、一个布尔），避免为了画 30 行而克隆 10 万条条目。

/// 预览面板要画的内容：图片路径或文本首段。
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewMeta {
    pub path: PathBuf,
    pub kind: crate::fs::entry::Glyph,
    pub type_name: String,
    pub size_text: String,
    pub mtime: i64,
    pub image: Option<PathBuf>,
    pub text: Option<String>,
}

thread_local! {
    static PREVIEW_META: RefCell<Option<PreviewMeta>> = const { RefCell::new(None) };
    static PREVIEW_DONE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

pub fn preview_meta() -> Option<PreviewMeta> {
    PREVIEW_META.with(|p| p.borrow().clone())
}

/// 焦点项变了就刷新预览内容；文本只读一次，不会每帧重复打开文件。
fn sync_preview_meta() {
    let want = peek(|m| {
        if !m.show_preview {
            return None;
        }
        let path = m.tab().focus.clone()?;
        if places::is_virtual(&path) {
            return None;
        }
        Some(path)
    });
    let done = PREVIEW_DONE.with(|d| d.borrow().clone());
    if want == done {
        return;
    }
    PREVIEW_DONE.with(|d| *d.borrow_mut() = want.clone());
    let Some(path) = want else {
        PREVIEW_META.with(|p| *p.borrow_mut() = None);
        return;
    };
    let entry = peek(|m| m.tab().entries.iter().find(|e| e.path == path).cloned());
    let Some(e) = entry else {
        PREVIEW_META.with(|p| *p.borrow_mut() = None);
        return;
    };
    let kind = crate::ui::icons::glyph_for(&e);
    let picture = kind == crate::fs::entry::Glyph::Picture && !e.is_dir;
    let meta = PreviewMeta {
        path: e.path.clone(),
        kind,
        type_name: e.type_name(),
        size_text: crate::fs::format::human_size(e.size, e.is_dir),
        mtime: e.mtime_ms,
        image: picture.then(|| e.path.clone()),
        text: if e.is_dir || picture {
            None
        } else {
            Some(read_snippet(&e.path))
        },
    };
    PREVIEW_META.with(|p| *p.borrow_mut() = Some(meta));
    bump();
}

/// 取文本文件开头若干字节（预览与快速查看共用）。
pub fn preview_snippet(path: &Path) -> String {
    read_snippet(path)
}

/// 取文本文件开头若干字节（非 UTF-8 时给一句提示）。
fn read_snippet(path: &Path) -> String {
    const MAX: usize = 4096;
    let mut buf = vec![0u8; MAX];
    let Ok(mut f) = std::fs::File::open(path) else {
        return "（无法读取内容）".to_string();
    };
    let n = match std::io::Read::read(&mut f, &mut buf) {
        Ok(n) => n,
        Err(_) => return "（无法读取内容）".to_string(),
    };
    buf.truncate(n);
    match String::from_utf8(buf) {
        Ok(s) if s.trim().is_empty() => "（空文件）".to_string(),
        Ok(s) => s,
        Err(_) => "（不是文本文件）".to_string(),
    }
}

/// Ctrl+A 全选 / Ctrl+I 反向选择（按当前视图顺序，同时把锚点放到首行）。
pub fn select_all() {
    let paths = peek(|m| {
        let tab = m.tab();
        tab.view
            .iter()
            .filter_map(|&i| tab.entries.get(i))
            .map(|e| e.path.clone())
            .collect::<Vec<_>>()
    });
    with_model(|m| {
        let tab = m.tab_mut();
        tab.selected.clear();
        tab.anchor = tab.view.first().copied();
        tab.selected.extend(paths);
    });
    bump();
}

pub fn invert_selection() {
    let flipped = peek(|m| {
        let tab = m.tab();
        tab.view
            .iter()
            .filter_map(|&i| tab.entries.get(i))
            .filter(|e| !tab.is_selected(&e.path))
            .map(|e| e.path.clone())
            .collect::<Vec<_>>()
    });
    with_model(|m| {
        let tab = m.tab_mut();
        tab.selected.clear();
        tab.selected.extend(flipped);
    });
    bump();
}

/// 属性对话框的数据快照（组合期一次算完，绘制只读缓存）。
#[derive(Clone, Debug)]
pub struct Props {
    pub path: PathBuf,
    pub title: String,
    pub type_text: String,
    pub full_path: String,
    pub created: String,
    pub modified: String,
    pub accessed: String,
    pub attrs: String,
    pub size_text: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub volume: String,
    pub free_text: String,
    pub total_text: String,
    pub total_bytes: u64,
}

pub fn close_props() {
    with_model(|m| m.props = None);
    bump();
}

pub fn props_snapshot() -> Option<Props> {
    let path = props_path()?;
    let md = std::fs::metadata(&path).ok()?;
    let time = |t: std::io::Result<std::time::SystemTime>| {
        t.ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    };
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let is_dir = md.is_dir();
    let mut attrs = Vec::new();
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
        let w: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let a = unsafe { GetFileAttributesW(w.as_ptr()) };
        if a != INVALID_FILE_ATTRIBUTES {
            if a & 0x1 != 0 { attrs.push("只读") }
            if a & 0x2 != 0 { attrs.push("隐藏") }
            if a & 0x4 != 0 { attrs.push("系统") }
            if a & 0x20 != 0 { attrs.push("存档") }
            if a & 0x100 != 0 { attrs.push("临时文件") }
            if a & 0x400 != 0 { attrs.push("压缩") }
            if a & 0x800 != 0 { attrs.push("加密") }
        }
    }
    let (files, bytes) = if is_dir {
        count_tree(&path, 20000)
    } else {
        (0, md.len())
    };
    let volume = places::volume_tag(&path);
    let (free, total) = places::space_of(&path).unwrap_or((0, 0));
    Some(Props {
        title: name.clone(),
        type_text: if is_dir {
            format!("文件夹，{files} 个文件")
        } else {
            crate::fs::entry::type_name_of(&ext)
        },
        full_path: path.to_string_lossy().into_owned(),
        created: crate::fs::format::format_mtime_full(time(md.created())),
        modified: crate::fs::format::format_mtime_full(time(md.modified())),
        accessed: crate::fs::format::format_mtime_full(time(md.accessed())),
        attrs: if attrs.is_empty() { "常规".to_string() } else { attrs.join("、") },
        size_text: crate::fs::format::human_size(bytes, false),
        size_bytes: bytes,
        is_dir,
        volume,
        free_text: crate::fs::format::human_size(free, false),
        total_text: crate::fs::format::human_size(total, false),
        total_bytes: total,
        path,
    })
}

/// 目录统计（文件数 + 字节数），带上限避免超大目录卡住对话框。
fn count_tree(path: &Path, cap: usize) -> (usize, u64) {
    let mut stack = vec![path.to_path_buf()];
    let (mut n, mut bytes) = (0usize, 0u64);
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for de in rd.flatten() {
            if n >= cap {
                return (n, bytes);
            }
            let Ok(md) = de.metadata() else { continue };
            if md.is_dir() {
                stack.push(de.path());
            } else {
                n += 1;
                bytes += md.len();
            }
        }
    }
    (n, bytes)
}

/// Shift+Delete 的「永久删除」确认。
pub fn ask_purge(paths: Vec<PathBuf>) {
    with_model(|m| {
        m.purge = Some(paths);
        m.quick_look = None;
    });
    bump();
}

pub fn purge_request() -> Option<Vec<PathBuf>> {
    peek(|m| m.purge.clone())
}

pub fn answer_purge(confirmed: bool) {
    let paths = with_model(|m| {
        let p = m.purge.take();
        if confirmed { p } else { None }
    });
    if let Some(paths) = paths {
        purge_now(&paths);
    }
    bump();
}

/// 真的删掉（不走回收站）：确认对话框点「删除」后调用。
fn purge_now(paths: &[PathBuf]) {
    let n = paths.len();
    match crate::fs::ops::delete_forever(paths) {
        Ok(done) => {
            toast(&format!("已永久删除 {done}/{} 项", n));
            refresh();
        }
        Err(e) => toast(&format!("删除失败：{e}")),
    }
}

/// 冲突对话框里待决的条目（源路径 → 目标路径）。
pub fn conflict_entries() -> Vec<(PathBuf, PathBuf)> {
    peek(|m| m.conflict.as_ref().map(|c| c.items.clone()).unwrap_or_default())
}

/// Enter / Alt+↓：进入目录，或用系统关联程序打开焦点项。
pub fn open_focused() {
    if let Some(e) = focus_entry() {
        open_entry(&e);
    }
}

pub fn open_entry_or_focus() {
    open_focused();
}

/// Home / End：焦点直接落到首/末行。
pub fn jump_focus(i: usize) {
    select_row(i, false, false);
}

/// Ctrl+0：回到详细信息视图。
pub fn zoom_reset() {
    set_view_mode(ViewMode::Details);
}

/// 标签页图标：主页 / 此电脑 / 快速访问里的已知文件夹 / 普通目录。
pub fn tab_glyph(i: usize) -> crate::fs::entry::Glyph {
    use crate::fs::entry::Glyph;
    peek(|m| match m.tabs.get(i) {
        None => Glyph::Folder,
        Some(t) => {
            let p = t.path.clone();
            if is_home(&p) {
                Glyph::Home
            } else if is_this_pc(&p) {
                Glyph::Drive
            } else if let Some((kf, _)) =
                places::quick_access().into_iter().find(|(_, q)| places::same_path(q, &p))
            {
                kf.glyph()
            } else if p.is_dir() {
                Glyph::Folder
            } else {
                Glyph::Document
            }
        }
    })
}

/// 「向上」按钮是否可用（虚拟页没有父目录）。
pub fn can_up() -> bool {
    peek(|m| {
        let p = m.tab().path.clone();
        !is_home(&p) && !is_this_pc(&p) && places::parent_dir(&p).is_some()
    })
}

/// F2：重命名焦点行（没有焦点就第一项）。
pub fn rename_focused() {
    let row = peek(|m| {
        let tab = m.tab();
        match tab.focus.clone() {
            Some(f) => tab.index_of(&f),
            None => (!tab.view.is_empty()).then_some(0),
        }
    });
    if let Some(r) = row {
        begin_rename(r);
    }
}

/// 状态栏左侧：项目数 / 搜索结果 / 加载与错误提示。
pub fn status_text() -> String {
    peek(|m| {
        let tab = m.tab();
        if let Some(s) = &tab.search {
            // 说明搜索范围，否则用户会以为结果只来自当前这一层。
            let scope = s
                .root
                .to_string_lossy()
                .trim_end_matches(['/', '\\'])
                .to_string();
            return format!(
                "在 {scope} 中搜索：{} 项（已扫描 {} 个目录）{}",
                s.hits.len(),
                s.scanned,
                if s.done { "" } else { "，正在搜索…" }
            );
        }
        let total = tab.entries.iter().filter(|e| !e.hidden || m.show_hidden).count();
        let shown = tab.row_count();
        let mut text = if shown == total {
            format!("{total} 个项目")
        } else {
            format!("{shown} / {total} 个项目（已筛选）")
        };
        if tab.loading {
            text.push_str("，正在读取…");
        }
        if let Some(e) = &tab.error {
            text.push_str("，");
            text.push_str(e);
        }
        text
    })
}

/// 状态栏右侧：选区摘要。
pub fn selection_text() -> String {
    peek(|m| {
        let tab = m.tab();
        let n = tab.selected.len();
        if n == 0 {
            return String::new();
        }
        if n == 1 {
            let p = tab.selected.iter().next().cloned().unwrap_or_default();
            // 用列表里的显示名（虚拟条目「桌面」而不是路径尾的 "Desktop"）。
            let name = tab
                .entries
                .iter()
                .find(|e| e.path == p)
                .map(|e| e.name.clone())
                .unwrap_or_else(|| {
                    p.file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.to_string_lossy().into_owned())
                });
            return format!("{name} 已选中");
        }
        let bytes: u64 = tab
            .selected
            .iter()
            .filter_map(|p| tab.entries.iter().find(|e| &e.path == p))
            .filter(|e| e.size_known)
            .map(|e| e.size)
            .sum();
        let text = format!("已选中 {n} 个项目");
        if bytes > 0 {
            format!("{text}，{}", crate::fs::format::human_size(bytes, false))
        } else {
            text
        }
    })
}

/// 当前目录剩余空间（状态栏右下角，与资源管理器一致）。
pub fn space_text() -> String {
    peek(|m| {
        let p = m.tab().path.clone();
        if is_virtual(&p) {
            return String::new();
        }
        match places::space_of(&p) {
            Some((free, total)) if total > 0 => format!(
                "{} 可用，共 {}",
                crate::fs::format::human_size(free, false),
                crate::fs::format::human_size(total, false)
            ),
            _ => String::new(),
        }
    })
}

pub fn tab_count() -> usize {
    peek(|m| m.tabs.len())
}

pub fn active_index() -> usize {
    peek(|m| m.active.min(m.tabs.len().saturating_sub(1)))
}

pub fn tab_title(i: usize) -> String {
    peek(|m| m.tabs.get(i).map(Tab::title).unwrap_or_default())
}

pub fn current_path() -> PathBuf {
    peek(|m| m.tab().path.clone())
}

pub fn row_count() -> usize {
    peek(|m| m.tab().row_count())
}

pub fn row_entry(i: usize) -> Option<FsEntry> {
    peek(|m| m.tab().row(i).cloned())
}

pub fn row_is_selected(i: usize) -> bool {
    peek(|m| m.tab().row(i).is_some_and(|e| m.tab().is_selected(&e.path)))
}

pub fn row_is_focused(i: usize) -> bool {
    peek(|m| m.tab().row(i).is_some_and(|e| m.tab().focus.as_ref() == Some(&e.path)))
}

/// 路径 → 可见行下标。
pub fn row_of(p: &Path) -> Option<usize> {    peek(|m| m.tab().index_of(p))
}

/// 焦点行下标（无焦点时 0，供键盘导航与菜单兜底）。
pub fn focus_row_index() -> usize {
    peek(|m| {
        let tab = m.tab();
        tab.focus.as_ref().and_then(|p| tab.index_of(p)).unwrap_or(0)
    })
}

pub fn rename_row() -> Option<usize> {
    peek(|m| m.tab().renaming)
}

pub fn selected_count() -> usize {
    peek(|m| m.tab().selected.len())
}

pub fn view_mode() -> ViewMode {
    peek(|m| m.tab().view_mode)
}

pub fn sort_spec() -> SortSpec {
    peek(|m| m.tab().sort)
}

pub fn query() -> String {
    peek(|m| m.tab().query.clone())
}

pub fn is_loading() -> bool {
    peek(|m| m.tab().loading)
}

pub fn error_text() -> Option<String> {
    peek(|m| m.tab().error.clone())
}

pub fn can_back() -> bool {
    peek(|m| !m.tab().back.is_empty())
}

pub fn can_forward() -> bool {
    peek(|m| !m.tab().forward.is_empty())
}

/// 当前列表是否来自递归搜索结果（而非目录内容）。
pub fn in_search() -> bool {
    peek(|m| m.tab().search.is_some())
}

/// 递归搜索仍在后台跑。
pub fn search_running() -> bool {
    peek(|m| m.tab().search.as_ref().is_some_and(|s| !s.done))
}

pub fn is_dark() -> bool {
    peek(|m| m.dark)
}

pub fn preview_open() -> bool {
    peek(|m| m.show_preview)
}

pub fn hidden_shown() -> bool {
    peek(|m| m.show_hidden)
}

pub fn toast_text() -> Option<String> {
    peek(|m| m.toast.clone())
}

pub fn quick_look_path() -> Option<PathBuf> {
    peek(|m| m.quick_look.clone())
}

pub fn props_path() -> Option<PathBuf> {
    peek(|m| m.props.clone())
}

/// 传输进度快照：`(已完成字节, 总字节, 当前文件)`。
pub fn progress_snapshot() -> Option<(u64, u64, String)> {
    peek(|m| m.progress.as_ref().map(|p| (p.done, p.total, p.current.clone())))
}

pub fn address_edit() -> bool {
    peek(|m| m.address_edit)
}

pub fn address_text() -> String {
    peek(|m| m.address_text.clone())
}

/// 地址栏文本：编辑中读输入框状态，否则读模型里缓存的路径。
pub fn address_shown() -> String {
    if peek(|m| m.address_edit) {
        address_state().read_clone()
    } else {
        address_text()
    }
}

pub fn begin_address_edit() {
    let path = peek(|m| m.tab().path.to_string_lossy().into_owned());
    with_model(|m| {
        m.address_edit = true;
        m.address_text = path.clone();
    });
    let st = address_state();
    st.set(path);
    SEARCH_LAST.with(|c| *c.borrow_mut() = st.read_clone());
    request_field_focus(Field::Address);
    bump();
}

pub fn end_address_edit(apply: bool) {
    let raw = address_shown();
    with_model(|m| m.address_edit = false);
    compose::input_router::blur();
    if apply {
        if let Some(p) = places::parse_address(&raw) {
            navigate(&p);
            return;
        }
        toast("路径无法解析");
    } else {
        address_state().set(address_text());
    }
    bump();
}

/// 属性面板/预览用：某路径的条目信息（虚拟页条目也能取到）。
pub fn entry_at(path: &Path) -> Option<FsEntry> {
    peek(|m| {
        let tab = m.tab();
        tab.entries.iter().find(|e| e.path == path).cloned()
    })
}

/// 该项是否在「剪切」剪贴板里（列表用半透明图标提示）。
pub fn is_cut(path: &Path) -> bool {
    peek(|m| match &m.clip {
        Some((ClipKind::Cut, items)) => items.iter().any(|p| p == path),
        _ => false,
    })
}

pub fn row_is_selected_path(path: &Path) -> bool {
    peek(|m| m.tab().is_selected(path))
}

/// 只选中这一项（右键菜单前的常规预处理）。
pub fn select_row_only(path: &Path) {
    with_model(|m| {
        let tab = m.tab_mut();
        tab.selected.clear();
        tab.selected.insert(path.to_path_buf());
        tab.focus = Some(path.to_path_buf());
        tab.anchor = tab.index_of(path);
    });
    bump();
}
