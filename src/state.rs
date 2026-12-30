//! Model 层 + 视图只读投影：MVI 里的「M」，外加把状态喂给组合期的那套 getter。
//!
//! 模型放在线程局部的 `RefCell<Model>` 里，UI 只订阅一个 `revision` 计数。为什么不把
//! `Vec<FsEntry>` 塞进 `MutableState`：10 万条目录时每次重组都要克隆整个列表
//! （`MutableState::get()` 返回克隆），会把「永不冻结」变成「每帧拷贝几十 MB」。现在重组
//! 只 bump 一个 u64，列表按可见行下标取条目，成本与可见行数成正比。
//!
//! 这里**没有**任何「改状态」的函数：所有转移都在 `crate::mvi::reducer`，入口是
//! `crate::mvi::dispatch(Intent)`。本文件只留三类东西——数据定义、组合期要读的快照、
//! 以及文本框这类「视图侧缓冲」与模型的桥。

use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

use rustmp::runtime::prelude::{MutableState, mutableStateOf};

use crate::fs::entry::{Category, FsEntry, SortSpec};
use crate::fs::hash::HashKind;
use crate::fs::open_with::OpenWithApp;
use crate::fs::ops::UndoStep;
use crate::fs::places::{self, THIS_PC, TRASH_VIRTUAL};
use crate::ui::menu::MItem;

/// 全局惰性单元：取代每线程独立的状态容器，保留 `Cell`/`RefCell` 的重入短借用语义。
///
/// 不变量：这些状态只由 UI 主线程访问；后台扫描/传输只碰 fs 模块自己的 Mutex 收件箱。
/// 测试可能跑在不同线程上，但用测试锁串行化，不会同时访问。
pub struct MainCell<T> {
    value: UnsafeCell<T>,
    owner: OnceLock<std::thread::ThreadId>,
}

unsafe impl<T> Send for MainCell<T> {}
unsafe impl<T> Sync for MainCell<T> {}

impl<T> MainCell<T> {
    pub const fn new(value: T) -> Self {
        Self {
            value: UnsafeCell::new(value),
            owner: OnceLock::new(),
        }
    }

    #[inline]
    fn check(&'static self) {
        let id = std::thread::current().id();
        match self.owner.get() {
            Some(_owner) => {
                // 测试可能在不同线程上串行跑，生产代码必须守住单线程不变量。
                #[cfg(not(test))]
                assert_eq!(*_owner, id, "全局 UI 状态被非 UI 线程访问");
            }
            None => {
                let _ = self.owner.set(id);
            }
        }
    }

    #[inline]
    pub fn with<R>(&'static self, f: impl FnOnce(&'static T) -> R) -> R {
        self.check();
        f(unsafe { &*self.value.get() })
    }
}

impl<T: Copy> MainCell<Cell<T>> {
    #[inline]
    pub fn get(&'static self) -> T {
        self.with(Cell::get)
    }
    #[inline]
    pub fn set(&'static self, value: T) {
        self.with(|c| c.set(value));
    }
    #[inline]
    pub fn replace(&'static self, value: T) -> T {
        self.with(|c| c.replace(value))
    }
}

impl<T: Copy + Default> MainCell<Cell<T>> {
    #[inline]
    pub fn take(&'static self) -> T {
        self.with(Cell::take)
    }
}

/// `MainCell` 的惰性版本：静态声明不必在编译期构造值（Model、HashMap 等）。
pub struct MainLazy<T> {
    cell: OnceLock<MainCell<T>>,
    init: fn() -> T,
}

impl<T> MainLazy<T> {
    pub const fn new(init: fn() -> T) -> Self {
        Self {
            cell: OnceLock::new(),
            init,
        }
    }

    #[inline]
    fn cell(&'static self) -> &'static MainCell<T> {
        self.cell.get_or_init(|| MainCell::new((self.init)()))
    }

    #[inline]
    pub fn with<R>(&'static self, f: impl FnOnce(&'static T) -> R) -> R {
        self.cell().with(f)
    }
}

impl<T: Copy> MainLazy<Cell<T>> {
    #[inline]
    pub fn get(&'static self) -> T {
        self.cell().get()
    }
    #[inline]
    pub fn set(&'static self, value: T) {
        self.cell().set(value);
    }
    #[inline]
    pub fn replace(&'static self, value: T) -> T {
        self.cell().replace(value)
    }
}

impl<T: Copy + Default> MainLazy<Cell<T>> {
    #[inline]
    pub fn take(&'static self) -> T {
        self.cell().take()
    }
}

/// 全局状态现在跨测试线程共享，会写模型的测试用这把锁串行化。
#[cfg(test)]
pub static UI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Details,
    LargeIcons,
    MediumIcons,
    List,
}

impl ViewMode {
    /// 持久化用的稳定编号（不要调整顺序，老配置要能继续读）。
    pub fn id(self) -> u8 {
        match self {
            Self::Details => 0,
            Self::LargeIcons => 1,
            Self::MediumIcons => 2,
            Self::List => 3,
        }
    }

    pub fn from_id(id: u8) -> Self {
        match id {
            1 => Self::LargeIcons,
            2 => Self::MediumIcons,
            3 => Self::List,
            _ => Self::Details,
        }
    }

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
            Self::LargeIcons => (116.0, 132.0),
            Self::MediumIcons => (96.0, 104.0),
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

/// 压缩包内条目复制的待办：解包前后要跨好几轮回执，先把上下文存在模型里。
///
/// `target` 是选定的目标目录：`None` 表示解包完只进剪贴板，等用户自己粘贴；
/// `Some(dir)` 表示解包完直接复制到该目录。
#[derive(Clone, Debug, PartialEq)]
pub struct PendingArchiveCopy {
    pub archive: PathBuf,
    pub entries: Vec<crate::fs::archive::ExtractEntry>,
    pub target: Option<PathBuf>,
}

/// 是否是个人目录。主页标签现在就指向这个真实路径，不再使用虚拟页。
pub fn is_home(path: &Path) -> bool {
    path == places::home_path()
}

pub fn is_this_pc(path: &Path) -> bool {
    let t = path.to_string_lossy();
    t == THIS_PC || t.starts_with("::{")
}

pub fn is_trash(path: &Path) -> bool {
    path.to_string_lossy() == TRASH_VIRTUAL
}

pub fn is_virtual(path: &Path) -> bool {
    is_this_pc(path) || is_trash(path)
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
    /// 正在改名的目标路径；存路径而非下标，后台扫描重排后不会改错文件。
    pub renaming: Option<PathBuf>,
    /// 新建后还没进列表的条目：扫描结果到位时再进入行内重命名。
    pub pending_rename: Option<PathBuf>,
    pub search: Option<SearchState>,
    /// 本标签页专属的侧栏导航树展开态（各标签页互不共用）。
    pub tree_expanded: HashSet<PathBuf>,
}

impl Tab {
    pub(crate) fn new(id: u64, path: PathBuf) -> Self {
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
            view_mode: ViewMode::LargeIcons,
            query: String::new(),
            selected: HashSet::new(),
            focus: None,
            anchor: None,
            renaming: None,
            pending_rename: None,
            category: Category::All,
            search: None,
            tree_expanded: HashSet::new(),
        }
    }

    pub fn title(&self) -> String {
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

    /// 第 i 个可见行的条目（搜索结果与目录条目统一走 `view`）。
    pub fn row(&self, i: usize) -> Option<&FsEntry> {
        let k = *self.view.get(i)?;
        match &self.search {
            Some(s) => s.hits.get(k),
            None => self.entries.get(k),
        }
    }

    pub fn row_count(&self) -> usize {
        self.view.len()
    }

    pub fn is_selected(&self, p: &Path) -> bool {
        self.selected.contains(p)
    }

    /// 可见行里第一条的位置（键盘导航起点）。
    pub fn index_of(&self, p: &Path) -> Option<usize> {
        (0..self.row_count()).find(|i| self.row(*i).is_some_and(|e| &e.path == p))
    }
}

/// 等待执行的粘贴操作（冲突对话框回答后才跑）。定义在 MVI 层：它是意图的载荷。
pub use crate::mvi::PendingOp;

pub struct ConflictReq {
    pub items: Vec<(PathBuf, PathBuf)>,
    pub op: PendingOp,
}

#[derive(Clone)]
pub struct Progress {
    pub id: u64,
    pub kind: ClipKind,
    pub done: u64,
    pub total: u64,
    pub current: String,
    /// 用户点了暂停：后台停在当前分块边界，点继续才恢复。
    pub paused: bool,
    /// 开始时的挂钟毫秒，用于对话框里估算速度和剩余时间。
    pub started_ms: i64,
}

/// “打开方式”对话框快照：目标文件、候选程序与用户当前选择。
#[derive(Clone, Debug)]
pub struct OpenWithReq {
    pub paths: Vec<PathBuf>,
    pub apps: Vec<OpenWithApp>,
    pub selected: usize,
    pub set_default: bool,
    /// 所有目标文件扩展名相同才有意义；否则禁用“设为默认”。
    pub ext: Option<String>,
    pub default_id: Option<String>,
}

/// 右键菜单 / 子菜单的视图状态。放在模型里，避免另设一组全局散装状态保存浮层开关。
#[derive(Clone, Debug, Default)]
pub struct MenuState {
    pub open: bool,
    pub pos: (f32, f32),
    pub sections: Vec<Vec<MItem>>,
    pub sub_open: bool,
    pub sub_pos: (f32, f32),
    pub sub_sections: Vec<Vec<MItem>>,
    pub sub_rect: (f32, f32, f32, f32),
    /// 子菜单延时关闭令牌：父项 leave 后给鼠标移入子菜单留一点时间。
    pub sub_close_token: u64,
}

/// 右键「校验和」对话框的一行结果：成功为摘要，失败为原因。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HashRow {
    pub path: PathBuf,
    pub value: Result<String, String>,
}

/// 校验和对话框的快照：同一批任务只算一种算法，结果按回执顺序追加。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HashDialog {
    pub kind: HashKind,
    pub rows: Vec<HashRow>,
    pub total: usize,
}

pub struct Model {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub clip: Option<(ClipKind, Vec<PathBuf>)>,
    pub undo: Vec<UndoStep>,
    pub redo: Vec<UndoStep>,
    pub conflict: Option<ConflictReq>,
    pub progress: Option<Progress>,
    /// 撤销/重做是阻塞池任务：同一时刻只允许一个，避免回执乱序和栈错乱。
    pub applying_step: bool,
    pub toast: Option<String>,
    /// 提示气泡的代次：新提示会让旧定时器失效，避免旧定时器抹掉新提示。
    pub toast_gen: u64,
    pub quick_look: Option<PathBuf>,
    pub props: Option<PathBuf>,
    /// 「打开方式」对话框的当前快照。
    pub open_with: Option<OpenWithReq>,
    /// 「校验和」对话框：后台逐文件回投的 MD5 / SHA-256 结果。
    pub hashes: Option<HashDialog>,
    /// 右键菜单 / 子菜单状态。
    pub menu: MenuState,
    /// 压缩包内条目复制的待办：先选目录（可空），再解包，最后落到剪贴板或目标目录。
    pub pending_archive_copy: Option<PendingArchiveCopy>,
    /// Shift+Delete 等待确认的永久删除请求。
    pub purge: Option<Vec<PathBuf>>,
    pub show_hidden: bool,
    pub show_preview: bool,
    pub dark: bool,
    pub address_edit: bool,
    pub address_text: String,
    pub recent: Vec<PathBuf>,
    pub next_id: u64,
    /// 后台任务（扫描 / 搜索 / 传输）的发号器：归约自己发号，发起动作时才不必等回执。
    pub next_token: u64,
    /// 系统回报的真实最大化状态（自绘按钮要据此画「最大化 / 还原」）。
    pub maximized: bool,
    /// 启动意图是否已经处理过（首个目录的后台扫描只发一次）。
    pub booted: bool,
    /// 状态版本号：归约每改一次数据就加一，`store` 据此决定要不要重组。
    pub stamp: u64,
    /// 焦点是否来自键盘导航：只有这时才把焦点行滚进视口，鼠标点选的行本来就在眼前。
    pub focus_scroll: bool,
}

impl Model {
    pub(crate) fn new() -> Self {
        let first = START_PATH.get().cloned().unwrap_or_else(places::home_path);
        let mut tab = Tab::new(1, first.clone());
        if is_this_pc(&first) {
            tab.entries = places::volume_entries();
            tab.view = (0..tab.entries.len()).collect();
        } else {
            // 扫描由 Startup 意图发起，建模型不发后台任务（token = 0 表示还没发起）。
            tab.loading = true;
            tab.token = 0;
        }
        Self {
            tabs: vec![tab],
            active: 0,
            clip: None,
            undo: Vec::new(),
            redo: Vec::new(),
            conflict: None,
            progress: None,
            applying_step: false,
            toast: None,
            toast_gen: 0,
            quick_look: None,
            props: None,
            open_with: None,
            hashes: None,
            menu: MenuState::default(),
            pending_archive_copy: None,
            purge: None,
            show_hidden: false,
            show_preview: preview_default(),
            dark: false,
            address_edit: false,
            address_text: first.to_string_lossy().into_owned(),
            recent: Vec::new(),
            next_id: 2,
            next_token: 0,
            maximized: false,
            booted: false,
            stamp: 0,
            focus_scroll: false,
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len() - 1)]
    }

    pub(crate) fn tab_mut(&mut self) -> &mut Tab {
        let i = self.active.min(self.tabs.len() - 1);
        &mut self.tabs[i]
    }
}

/// 启动目录：`filemgr <路径>` 写入，建模型时读一次。
static START_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_start_path(p: PathBuf) {
    let _ = START_PATH.set(p);
}

static MODEL: MainLazy<RefCell<Model>> = MainLazy::new(|| RefCell::new(Model::new()));
/// 固定 Panel 的组合上下文：面板内的只读快照都取这个标签页，而不是当前活动标签。
static CURRENT_TAB: MainLazy<Cell<Option<u64>>> = MainLazy::new(|| Cell::new(None));
static REV: MainLazy<RefCell<Option<MutableState<u64>>>> = MainLazy::new(|| RefCell::new(None));
static DARK: MainLazy<RefCell<Option<MutableState<bool>>>> = MainLazy::new(|| RefCell::new(None));
static RENAME: MainLazy<RefCell<Option<MutableState<String>>>> = MainLazy::new(|| RefCell::new(None));
static SEARCH: MainLazy<RefCell<Option<MutableState<String>>>> = MainLazy::new(|| RefCell::new(None));
static ADDRESS: MainLazy<RefCell<Option<MutableState<String>>>> = MainLazy::new(|| RefCell::new(None));
/// 上一次从搜索框读到的文本，用来区分「用户敲了框」和「模型换了 query」。
static SEARCH_LAST: MainLazy<RefCell<String>> = MainLazy::new(|| RefCell::new(String::new()));
/// 应用级默认视图，首次访问时从外部配置读入。
static DEFAULT_VIEW: MainLazy<Cell<Option<ViewMode>>> = MainLazy::new(|| Cell::new(None));
static THEME_INDEX: MainLazy<Cell<Option<usize>>> = MainLazy::new(|| Cell::new(None));
static THEME_STATE: MainLazy<RefCell<Option<MutableState<usize>>>> = MainLazy::new(|| RefCell::new(None));
/// 需要抢一次键盘焦点的编辑框（引擎只在点击时聚焦文本框，键盘入口得自己补）。
static FOCUS_REQUEST: MainLazy<Cell<Option<Field>>> = MainLazy::new(|| Cell::new(None));

#[cfg(test)]
static TEST_CONFIG_DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

fn config_path() -> PathBuf {
    #[cfg(test)]
    if let Some(dir) = TEST_CONFIG_DIR.lock().unwrap().as_ref() {
        return dir.join("config.tsv");
    }
    crate::fs::ops::app_data_dir().join("config.tsv")
}

/// 外部配置里的一个键值（`key<TAB>value`），不存在返回 `None`。
pub fn config_get(key: &str) -> Option<String> {
    let prefix = format!("{key}\t");
    std::fs::read_to_string(config_path())
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix(&prefix).map(|v| v.trim().to_string()))
}

/// 写外部配置；写盘失败时内存里仍然生效。
pub fn config_set(key: &str, value: &str) {
    if let Some(parent) = config_path().parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let text = std::fs::read_to_string(config_path()).unwrap_or_default();
    let prefix = format!("{key}\t");
    let found = text.lines().any(|line| line.starts_with(&prefix));
    let updated = if found {
        text.lines()
            .map(|line| {
                if line.starts_with(&prefix) {
                    format!("{prefix}{value}")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        let mut s = text.trim_end_matches('\n').to_string();
        if !s.is_empty() {
            s.push('\n');
        }
        s.push_str(&format!("{prefix}{value}"));
        s
    };
    let _ = std::fs::write(config_path(), format!("{updated}\n"));
}

/// 应用级默认视图：从外部配置读一次，之后以内存缓存为准。
pub fn default_view_mode() -> ViewMode {
    if let Some(mode) = DEFAULT_VIEW.get() {
        return mode;
    }
    let mode = config_get("view")
        .and_then(|v| v.parse::<u8>().ok())
        .map(ViewMode::from_id)
        .unwrap_or(ViewMode::LargeIcons);
    DEFAULT_VIEW.set(Some(mode));
    mode
}

pub fn save_default_view_mode(mode: ViewMode) {
    DEFAULT_VIEW.set(Some(mode));
    config_set("view", &mode.id().to_string());
}

/// 当前主题编号，首次从外部配置读入。
pub fn theme_id() -> usize {
    if let Some(id) = THEME_INDEX.get() {
        return id;
    }
    let max = crate::ui::theme::THEMES.len().saturating_sub(1);
    let id = config_get("theme")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(max);
    THEME_INDEX.set(Some(id));
    id
}

/// 供 App::content 订阅的主题状态：切换后整棵主题子树重组。
pub fn theme_state() -> MutableState<usize> {
    THEME_STATE.with(|c| {
        if c.borrow().is_none() {
            *c.borrow_mut() = Some(mutableStateOf(theme_id()));
        }
        c.borrow().clone().unwrap()
    })
}

pub fn set_theme_id(id: usize) {
    let max = crate::ui::theme::THEMES.len().saturating_sub(1);
    let id = id.min(max);
    THEME_INDEX.set(Some(id));
    theme_state().set(id);
    config_set("theme", &id.to_string());
}

/// 液态玻璃的启动值（外部配置）。
pub fn liquid_glass_default() -> bool {
    config_get("glass").map(|v| v == "1").unwrap_or(false)
}

pub fn save_liquid_glass(on: bool) {
    config_set("glass", if on { "1" } else { "0" });
    // 框架侧全局开关：读取 liquidGlassState().get() 的组合域随之重组，
    // 面板类 Surface 自动升级为 GlassPanel（backdrop blur + 高光 + 轮廓）。
    rustmp::material3::prelude::setLiquidGlass(on);
}

/// 预览窗格的启动值（外部配置），`"1"` 表示展开。
pub fn preview_default() -> bool {
    config_get("preview").as_deref() == Some("1")
}

pub fn save_preview_open(on: bool) {
    config_set("preview", if on { "1" } else { "0" });
}

/// 扩展名对应的配置键（统一小写、不带前导点）。
pub fn open_with_key(ext: &str) -> String {
    format!("open_with.{}", ext.trim().trim_start_matches('.').to_lowercase())
}

/// 读取某类文件保存的默认打开方式。
pub fn default_open_with(ext: &str) -> Option<String> {
    let key = open_with_key(ext);
    if key == "open_with." {
        return None;
    }
    config_get(&key).filter(|v| !v.is_empty())
}

/// 保存某类文件的默认打开方式。
pub fn save_default_open_with(ext: &str, app_id: &str) {
    let key = open_with_key(ext);
    if key == "open_with." {
        return;
    }
    config_set(&key, app_id);
    crate::fs::shell_icon::invalidate_cache();
}

/// 应用里能被键盘入口打开的文本框。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Rename,
    Address,
    Search,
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
/// 里面的值由 `sync_address_field` 从模型回填，初值给空串即可（非编辑态画的是模型）。
pub fn address_state() -> MutableState<String> {
    ADDRESS.with(|a| {
        let mut a = a.borrow_mut();
        let st = *a.get_or_insert_with(|| mutableStateOf(String::new()));
        st
    })
}

/// 搜索框状态（与活动标签的 `query` 双向对齐，见 `sync_search_field`）。
pub fn search_state() -> MutableState<String> {
    SEARCH.with(|s| {
        let mut s = s.borrow_mut();
        let st = *s.get_or_insert_with(|| mutableStateOf(String::new()));
        st
    })
}

/// 搜索框 → 意图的桥：只有「用户在框里改了字」才返回新文本。
///
/// 平台输入框的内容只能在帧里读回来，所以这里要分辨是谁改的：文本和上次读到的不一样
/// 就是用户敲的，交给 `Intent::Query`；只是模型换了（导航、Esc 清空），就把模型值回填
/// 进框，不算用户输入。
pub fn sync_search_field() -> Option<String> {
    let cur = search_state().get();
    let last = SEARCH_LAST.with(|c| c.borrow().clone());
    let model = peek_tab(|t| t.query.clone());
    if cur != last {
        SEARCH_LAST.with(|c| *c.borrow_mut() = cur.clone());
        if cur != model {
            return Some(cur);
        }
    } else if model != cur {
        search_state().set(model.clone());
        SEARCH_LAST.with(|c| *c.borrow_mut() = model);
    }
    None
}

/// 地址栏输入框回填（模型 → 视图）：值没变就不写，免得每帧白白失效一次重组。
pub fn sync_address_field(text: &str) {
    let st = address_state();
    if st.get() != text {
        st.set(text.to_string());
    }
}

/// 登记对 `revision` 的读取依赖（在组合作用域里调用）。
pub fn revision_state() -> MutableState<u64> {
    REV.with(|r| {
        let mut r = r.borrow_mut();
        let st = r.get_or_insert_with(|| mutableStateOf(0u64));
        *st
    })
}

/// 暗色开关单独做成可观察状态：`App::content()` 读它，切换时整个主题子树才会重组
/// （`revision` 只被外壳子树读，不足以换肤）。
pub fn dark_state() -> MutableState<bool> {
    DARK.with(|d| {
        let mut d = d.borrow_mut();
        let st = d.get_or_insert_with(|| mutableStateOf(false));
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

/// 上一帧观察到的就绪图标数。目标分支靠框架 `consume_decoded()` 触发重组，
/// 当前 rustmp 没有该钩子，改由帧泵检测后台解码完成，补一次重组让列表换上真实图标。
static ICON_EPOCH: MainLazy<Cell<u64>> = MainLazy::new(|| Cell::new(0));

pub fn sync_icon_epoch() {
    let now = crate::fs::shell_icon::ready_epoch();
    let prev = ICON_EPOCH.with(|e| e.get());
    if now != prev {
        ICON_EPOCH.with(|e| e.set(now));
        bump();
    }
}

pub fn with_model<R>(f: impl FnOnce(&mut Model) -> R) -> R {
    MODEL.with(|m| f(&mut m.borrow_mut()))
}

pub fn peek<R>(f: impl FnOnce(&Model) -> R) -> R {
    MODEL.with(|m| f(&m.borrow()))
}

/// 进入某个标签页的固定 Panel 组合上下文。
pub fn with_tab_ctx<R>(id: u64, f: impl FnOnce() -> R) -> R {
    let prev = CURRENT_TAB.with(|c| c.replace(Some(id)));
    let out = f();
    CURRENT_TAB.with(|c| c.set(prev));
    out
}

/// 面板快照要读的标签页：优先组合上下文，否则活动标签。
fn tab_for(m: &Model) -> &Tab {
    CURRENT_TAB
        .with(|c| c.get())
        .and_then(|id| m.tabs.iter().find(|t| t.id == id))
        .unwrap_or_else(|| m.tab())
}

fn peek_tab<R>(f: impl FnOnce(&Tab) -> R) -> R {
    peek(|m| f(tab_for(m)))
}

// ══════════════════════════ 快照：标签页 ══════════════════════════

pub fn tab_path(i: usize) -> Option<PathBuf> {
    peek(|m| m.tabs.get(i).map(|t| t.path.clone()))
}

// ══════════════════════════ 快照：视图设置 ═════════════════════════

pub fn category() -> Category {
    peek_tab(|t| t.category)
}

// ══════════════════════════ 快照：选择与焦点 ════════════════════════

pub fn focus_entry() -> Option<FsEntry> {
    peek(|m| {
        let tab = tab_for(m);
        let f = tab.focus.as_ref()?;
        (0..tab.row_count())
            .filter_map(|i| tab.row(i))
            .find(|e| &e.path == f)
            .cloned()
    })
}

// ══════════════════════ 快照：剪贴板与撤销栈 ════════════════════

/// 行内重命名编辑框的内容（一个全局字段，同时只有一行在改名）。
pub fn rename_text() -> MutableState<String> {
    RENAME.with(|r| {
        let mut r = r.borrow_mut();
        let st = *r.get_or_insert_with(|| mutableStateOf(String::new()));
        st
    })
}

pub fn has_clipboard() -> bool {
    peek(|m| m.clip.is_some())
}

pub fn can_undo() -> bool {
    peek(|m| !m.undo.is_empty())
}

pub fn can_redo() -> bool {
    peek(|m| !m.redo.is_empty())
}

// ══════════════════════════════ 窗口（自绘标题栏 + 最大化状态） ══════════════════════════════

/// 本进程主窗口的 HWND，-1 = 还没查到。
#[cfg(windows)]
static HWND: MainLazy<Cell<isize>> = MainLazy::new(|| Cell::new(-1));
/// 窗口实测尺寸：由 desktop 的 `onResize` 写入，组合期和帧驱动都从这里读。
static ROOT_SIZE: MainLazy<Cell<(f32, f32)>> = MainLazy::new(|| Cell::new((0.0, 0.0)));
static VIEWPORT: MainLazy<RefCell<Option<MutableState<(f32, f32)>>>> =
    MainLazy::new(|| RefCell::new(None));

pub fn set_viewport(w: f32, h: f32) {
    ROOT_SIZE.with(|c| c.set((w, h)));
    if let Some(st) = VIEWPORT.with(|v| v.borrow().clone()) {
        st.set((w, h));
    }
}

pub fn viewport() -> (f32, f32) {
    ROOT_SIZE.with(|c| c.get())
}

/// 最近一次鼠标位置：右键菜单等交互从桌面事件组件写入，菜单自行读取。
static POINTER: MainLazy<Cell<(f32, f32)>> = MainLazy::new(|| Cell::new((0.0, 0.0)));

pub fn set_pointer(x: f32, y: f32) {
    POINTER.with(|p| p.set((x, y)));
}

pub fn last_pointer() -> (f32, f32) {
    POINTER.with(|p| p.get())
}

/// 组合期读它登记重组依赖，窗口尺寸变化即可重排整窗。
pub fn viewport_state() -> MutableState<(f32, f32)> {
    VIEWPORT.with(|v| {
        let mut v = v.borrow_mut();
        *v.get_or_insert_with(|| mutableStateOf(viewport()))
    })
}

/// 按标题找一次主窗口并缓存；没找到时保持「未查」，下一帧再试（窗口可能还没建好）。
#[cfg(windows)]
fn our_hwnd() -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;
    HWND.with(|c| {
        if c.get() < 0 {
            let mut title: Vec<u16> = "文件管理器"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let h = unsafe { FindWindowW(std::ptr::null(), title.as_mut_ptr()) } as isize;
            if h != 0 {
                c.set(h);
            }
        }
        c.get()
    })
}

pub fn window_maximized() -> bool {
    peek(|m| m.maximized)
}

/// 无边框窗口在 Win11 上默认是直角，显式要一次圆角，观感和带系统标题栏时一致。
#[cfg(windows)]
pub fn apply_window_style() {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
    };
    let hwnd = our_hwnd();
    if hwnd <= 0 {
        return;
    }
    const DWMWCP_ROUND: i32 = 2;
    unsafe {
        DwmSetWindowAttribute(
            hwnd as windows_sys::Win32::Foundation::HWND,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &DWMWCP_ROUND as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        )
    };
}

#[cfg(not(windows))]
pub fn apply_window_style() {}

// ═══════════════════ 视图侧缓存（store 每帧调用）═══════════════════

/// 外壳根节点的尺寸（= 上一轮布局真正用到的视口）相对上一次是否变了。
///
/// 帧驱动跑在任何窗口上下文之外，`viewport_size()` 在那里只会拿到兜底的 800×600，
/// 所以得自己查。问系统要写平台专属代码，问引擎不用：节点表是全局的，根节点的宽高
/// 正是布局的结果，三个桌面平台读法一样。代价是慢一帧——这一帧先按新尺寸排好版，
/// 下一帧的驱动才发现「该重组了」。
///
/// 退化尺寸（最小化时是 0）直接跳过：这一刻没有可看的画面，硬重组还会把视口宽度
/// 算成负数的分支带进组合期。
pub(crate) fn viewport_changed() -> bool {
    // rustmp 的 `viewport_state()` 直接登记组合依赖，尺寸变化自然重组，不必再 bump。
    false
}

// ══════════════════════════ UI 只读快照 ══════════════════════════
//
// UI 组合期只取需要的一小块（一行文本、一个布尔），避免为了画 30 行而克隆 10 万条条目。

/// 预览面板要画的内容：图片路径或文本首段。
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewMeta {
    pub path: PathBuf,
    pub kind: crate::fs::entry::Glyph,
    pub is_link: bool,
    pub type_name: String,
    pub size_text: String,
    pub mtime: i64,
    pub image: Option<PathBuf>,
    pub text: Option<String>,
}

static PREVIEW_META: MainLazy<RefCell<Option<PreviewMeta>>> = MainLazy::new(|| RefCell::new(None));
static PREVIEW_DONE: MainLazy<RefCell<Option<PathBuf>>> = MainLazy::new(|| RefCell::new(None));
static ARCHIVE_PREVIEW: MainLazy<RefCell<Option<crate::fs::archive::ArchivePreview>>> =
    MainLazy::new(|| RefCell::new(None));

pub fn preview_meta() -> Option<PreviewMeta> {
    PREVIEW_META.with(|p| p.borrow().clone())
}

/// 压缩包结构只属于预览缓存，挂在焦点路径上，过期结果由 UI 比对路径丢弃。
pub fn archive_preview() -> Option<crate::fs::archive::ArchivePreview> {
    ARCHIVE_PREVIEW.with(|p| p.borrow().clone())
}

/// 压缩包树里展开的节点，按「压缩包路径 + 节点相对路径」存，切文件就清掉。
static ARCHIVE_EXPANDED: MainLazy<RefCell<HashSet<(PathBuf, String)>>> =
    MainLazy::new(|| RefCell::new(HashSet::new()));

pub fn archive_node_expanded(archive: &Path, node: &str) -> bool {
    ARCHIVE_EXPANDED.with(|e| e.borrow().contains(&(archive.to_path_buf(), node.to_string())))
}

pub fn toggle_archive_node(archive: &Path, node: String) {
    let key = (archive.to_path_buf(), node);
    ARCHIVE_EXPANDED.with(|e| {
        let mut e = e.borrow_mut();
        if !e.remove(&key) {
            e.insert(key);
        }
    });
    bump();
}

pub(crate) fn clear_archive_nodes(archive: Option<&Path>) {
    ARCHIVE_EXPANDED.with(|e| {
        let mut e = e.borrow_mut();
        match archive {
            Some(path) => e.retain(|(p, _)| p != path),
            None => e.clear(),
        }
    });
}

/// 压缩包树里的多选集合，按「压缩包路径 + 条目相对路径 + 是否目录」存，切到别的包就清掉。
///
/// 带上 `is_dir` 是因为很多 zip 不含显式目录条目，解包时要靠它判断该不该补建目录。
static ARCHIVE_SELECTED: MainLazy<RefCell<HashSet<(PathBuf, String, bool)>>> =
    MainLazy::new(|| RefCell::new(HashSet::new()));
/// Shift 连选的锚点：上一次点击的行。
static ARCHIVE_ANCHOR: MainLazy<RefCell<Option<(PathBuf, String)>>> =
    MainLazy::new(|| RefCell::new(None));

/// 最近一次指针按下的修饰键 `(ctrl, shift)`，组合期点击回调读取。
static MODS: MainLazy<Cell<(bool, bool)>> = MainLazy::new(|| Cell::new((false, false)));

pub fn set_mods(ctrl: bool, shift: bool) {
    MODS.with(|m| m.set((ctrl, shift)));
}

pub fn mods() -> (bool, bool) {
    MODS.with(|m| m.get())
}

/// 压缩包预览树的首行索引，滚轮只改它。
static ARCHIVE_SCROLL: MainLazy<Cell<usize>> = MainLazy::new(|| Cell::new(0));

pub fn archive_scroll() -> usize {
    ARCHIVE_SCROLL.with(|s| s.get())
}

pub fn set_archive_scroll(row: usize) {
    ARCHIVE_SCROLL.with(|s| s.set(row));
}

pub fn scroll_archive_by_rows(delta: i32) {
    let cur = archive_scroll() as i32;
    let next = (cur + delta).max(0) as usize;
    if next != archive_scroll() {
        set_archive_scroll(next);
        bump();
    }
}

/// 文本预览的滚动行号（按预览文件路径记忆，换文件自动归零）。
static PREVIEW_TEXT_SCROLL: MainLazy<std::cell::RefCell<(std::path::PathBuf, usize)>> =
    MainLazy::new(|| std::cell::RefCell::new((std::path::PathBuf::new(), 0)));

pub fn preview_text_scroll(path: &std::path::Path) -> usize {
    PREVIEW_TEXT_SCROLL.with(|s| {
        let (p, row) = s.borrow().clone();
        if &p == path { row } else { 0 }
    })
}

/// 滚轮滚动文本预览；`max_scroll` 是最大可滚动行数，超出被夹住。
pub fn scroll_preview_text_by_rows(path: &std::path::Path, delta: i32, max_scroll: usize) {
    let cur = preview_text_scroll(path) as i32;
    let next = (cur + delta).clamp(0, max_scroll as i32) as usize;
    if next != preview_text_scroll(path) {
        PREVIEW_TEXT_SCROLL.with(|s| *s.borrow_mut() = (path.to_path_buf(), next));
        bump();
    }
}

/// 直接设置文本预览滚动行号（滚动条拖动/轨道点击用），夹在 `[0, max_scroll]`。
pub fn set_preview_text_scroll(path: &std::path::Path, row: usize, max_scroll: usize) {
    let next = row.min(max_scroll);
    if next != preview_text_scroll(path) {
        PREVIEW_TEXT_SCROLL.with(|s| *s.borrow_mut() = (path.to_path_buf(), next));
        bump();
    }
}

/// 文本预览折行缓存：大文件全文用真实字体测量很贵，绘制/滚动/命中每帧都要用，
/// 按「路径 + 面板宽度」缓存；`sync_preview` / `apply_preview_data` 在文本变化时失效。
static PREVIEW_TEXT_LAYOUT: MainLazy<
    RefCell<Option<(PathBuf, f32, Rc<Vec<crate::ui::preview::TextLine>>)>>,
> = MainLazy::new(|| RefCell::new(None));

pub fn preview_text_layout(
    path: &Path,
    text: &str,
    width: f32,
) -> Rc<Vec<crate::ui::preview::TextLine>> {
    PREVIEW_TEXT_LAYOUT.with(|s| {
        {
            let cached = s.borrow();
            if let Some((p, w, lines)) = cached.as_ref() {
                if p == path && (w - width).abs() < 0.5 {
                    return lines.clone();
                }
            }
        }
        let lines = Rc::new(crate::ui::preview::layout_text(text, width));
        *s.borrow_mut() = Some((path.to_path_buf(), width, lines.clone()));
        lines
    })
}

pub fn invalidate_preview_text_layout() {
    PREVIEW_TEXT_LAYOUT.with(|s| *s.borrow_mut() = None);
}

/// 文本预览选区：按路径记忆，存 `(锚点, 当前端)` 的**原文字节偏移**；换文件自动失效。
/// 存原文的偏移而不是折行后的行列，窗口宽度变化/滚动都不会让选区错位。
static PREVIEW_TEXT_SELECTION: MainLazy<RefCell<(PathBuf, Option<(usize, usize)>)>> =
    MainLazy::new(|| RefCell::new((PathBuf::new(), None)));

pub fn preview_text_selection(path: &Path) -> Option<(usize, usize)> {
    PREVIEW_TEXT_SELECTION.with(|s| {
        let (p, sel) = s.borrow().clone();
        if &p == path { sel } else { None }
    })
}

/// 归一化选区（小的在前），供绘制与复制使用。
pub fn preview_text_selection_range(path: &Path) -> Option<(usize, usize)> {
    preview_text_selection(path).map(|(a, b)| (a.min(b), a.max(b)))
}

pub fn set_preview_text_selection(path: &Path, sel: Option<(usize, usize)>) {
    PREVIEW_TEXT_SELECTION.with(|s| *s.borrow_mut() = (path.to_path_buf(), sel));
    bump();
}

pub fn archive_node_selected(archive: &Path, node: &str) -> bool {
    ARCHIVE_SELECTED.with(|s| {
        s.borrow()
            .iter()
            .any(|(p, k, _)| p == archive && k == node)
    })
}

/// 当前压缩包里选中的条目（相对路径 + 是否目录）。
pub fn archive_selected_nodes(archive: &Path) -> Vec<(String, bool)> {
    ARCHIVE_SELECTED.with(|s| {
        s.borrow()
            .iter()
            .filter(|(p, _, _)| p == archive)
            .map(|(_, k, d)| (k.clone(), *d))
            .collect()
    })
}

/// 预览面板里被选中的压缩包条目：`(压缩包路径, 条目列表)`。
///
/// 只在「当前焦点文件就是预览中的那个压缩包」且树里有选中项时返回 `Some`。
/// 全局快捷键据此把复制操作让给预览树，而不是中间列表的选中项。
pub fn preview_archive_selection() -> Option<(PathBuf, Vec<(String, bool)>)> {
    let archive = ARCHIVE_PREVIEW.with(|a| a.borrow().as_ref().map(|a| a.path.clone()))?;
    // 焦点已经跑别的文件时，树里的选中项是上一份预览留下的，不能再接管复制。
    let focused = PREVIEW_META.with(|p| p.borrow().as_ref().map(|m| m.path.clone()));
    if focused.as_deref() != Some(archive.as_path()) {
        return None;
    }
    let mut entries = archive_selected_nodes(&archive);
    if entries.is_empty() {
        return None;
    }
    // 选中项来自 HashSet，排序后顺序稳定，便于测试与展示。
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Some((archive, entries))
}

/// 单选：只保留这一个，并把它设为连选锚点。
pub fn archive_select_only(archive: &Path, node: &str, is_dir: bool) {
    let key = (archive.to_path_buf(), node.to_string());
    ARCHIVE_SELECTED.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(p, _, _)| p != archive);
        s.insert((key.0.clone(), key.1.clone(), is_dir));
    });
    ARCHIVE_ANCHOR.with(|a| *a.borrow_mut() = Some(key));
    bump();
}

/// 切换选中：Ctrl+点击用，不影响其它条目。
pub fn archive_toggle_selected(archive: &Path, node: &str, is_dir: bool) {
    let key = (archive.to_path_buf(), node.to_string());
    let mut now_selected = false;
    ARCHIVE_SELECTED.with(|s| {
        let mut s = s.borrow_mut();
        if s.remove(&(key.0.clone(), key.1.clone(), is_dir)) {
            now_selected = false;
        } else {
            s.insert((key.0.clone(), key.1.clone(), is_dir));
            now_selected = true;
        }
    });
    if now_selected {
        ARCHIVE_ANCHOR.with(|a| *a.borrow_mut() = Some(key));
    }
    bump();
}

/// 范围选中：从锚点到 `node`，`keys` 是当前可见行的顺序（相对路径 + 是否目录）。
pub fn archive_select_range(archive: &Path, keys: &[(String, bool)], node: &str) {
    let anchor = ARCHIVE_ANCHOR.with(|a| a.borrow().clone());
    let from = match anchor {
        Some((p, k)) if p == archive => keys.iter().position(|(x, _)| *x == k),
        _ => None,
    };
    let to = keys.iter().position(|(x, _)| x == node);
    let (Some(lo), Some(hi)) = (from, to) else {
        archive_select_only(archive, node, false);
        return;
    };
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    ARCHIVE_SELECTED.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(p, _, _)| p != archive);
        for (k, d) in &keys[lo..=hi] {
            s.insert((archive.to_path_buf(), k.clone(), *d));
        }
    });
    ARCHIVE_ANCHOR.with(|a| *a.borrow_mut() = Some((archive.to_path_buf(), node.to_string())));
    bump();
}

/// 清掉压缩包树的多选与锚点。
pub(crate) fn clear_archive_selection(archive: Option<&Path>) {
    ARCHIVE_SELECTED.with(|s| {
        let mut s = s.borrow_mut();
        match archive {
            Some(path) => s.retain(|(p, _, _)| p != path),
            None => s.clear(),
        }
    });
    ARCHIVE_ANCHOR.with(|a| {
        let mut a = a.borrow_mut();
        match archive {
            Some(path) => {
                if a.as_ref().is_some_and(|(p, _)| p == path) {
                    *a = None;
                }
            }
            None => *a = None,
        }
    });
}

/// 焦点项变了就刷新预览内容；文本只读一次，不会每帧重复打开文件。
pub(crate) fn sync_preview() {
    let want = peek(|m| {
        if !m.show_preview {
            return None;
        }
        let path = tab_for(m).focus.clone()?;
        if places::is_virtual(&path) {
            return None;
        }
        Some(path)
    });
    let done = PREVIEW_DONE.with(|d| d.borrow().clone());
    if want == done {
        return;
    }
    // 焦点离开了可预览文件：立刻取消旧任务，别让它继续占后台线程。
    // 新文件走 start() 时也会先 cancel；这里覆盖切到目录/虚拟页/关闭预览的情形。
    crate::fs::preview::cancel();
    PREVIEW_DONE.with(|d| *d.borrow_mut() = want.clone());
    ARCHIVE_PREVIEW.with(|a| *a.borrow_mut() = None);
    clear_archive_nodes(None);
    clear_archive_selection(None);
    invalidate_preview_text_layout();
    let Some(path) = want else {
        PREVIEW_META.with(|p| *p.borrow_mut() = None);
        return;
    };
    let entry = peek_tab(|t| t.entries.iter().find(|e| e.path == path).cloned());
    let Some(e) = entry else {
        PREVIEW_META.with(|p| *p.borrow_mut() = None);
        return;
    };
    let kind = crate::ui::icons::glyph_for(&e);
    if !e.is_dir {
        crate::fs::preview::start(e.path.clone());
    }
    let meta = PreviewMeta {
        path: e.path.clone(),
        kind,
        is_link: e.is_link,
        type_name: e.type_name(),
        size_text: crate::fs::format::human_size(e.size, e.is_dir),
        mtime: e.mtime_ms,
        image: None,
        text: if e.is_dir {
            None
        } else {
            Some("正在生成预览…".to_string())
        },
    };
    PREVIEW_META.with(|p| *p.borrow_mut() = Some(meta));
    bump();
}

/// 后台 Provider 回执落到视图缓存；过期路径直接丢弃。
pub(crate) fn apply_preview_data(path: &Path, data: crate::fs::preview::PreviewData) {
    let current = PREVIEW_META.with(|p| p.borrow().as_ref().map(|m| m.path.clone()));
    if current.as_deref() != Some(path) {
        return;
    }
    use crate::fs::preview::PreviewData;
    invalidate_preview_text_layout();
    match data {
        PreviewData::Text { text } => {
            // 后台线程不能调 t()：截断提示以哨兵回投，主线程在这里替换成译文。
            let text = if text.ends_with(PREVIEW_TRUNCATED_MARK) {
                let mut resolved = text
                    .trim_end_matches(PREVIEW_TRUNCATED_MARK)
                    .trim_end_matches('\n')
                    .to_string();
                resolved.push_str("\n\n");
                resolved.push_str(&crate::i18n::t("（文件较大，仅显示前 4 MB）"));
                resolved
            } else {
                text
            };
            PREVIEW_META.with(|p| {
                if let Some(m) = p.borrow_mut().as_mut() {
                    m.text = Some(text);
                    m.image = None;
                }
            });
            ARCHIVE_PREVIEW.with(|a| *a.borrow_mut() = None);
        }
        PreviewData::Image { path } => {
            PREVIEW_META.with(|p| {
                if let Some(m) = p.borrow_mut().as_mut() {
                    m.image = Some(path);
                    m.text = None;
                }
            });
        }
        PreviewData::Archive { preview } => {
            PREVIEW_META.with(|p| {
                if let Some(m) = p.borrow_mut().as_mut() {
                    m.text = None;
                    m.image = None;
                }
            });
            ARCHIVE_PREVIEW.with(|a| *a.borrow_mut() = Some(preview));
        }
        PreviewData::Error { message } => {
            let text = crate::i18n::t(&message);
            PREVIEW_META.with(|p| {
                if let Some(m) = p.borrow_mut().as_mut() {
                    m.text = Some(text);
                    m.image = None;
                }
            });
        }
    }
    bump();
}

/// 文本预览最多加载的字节数：超过则截断并提示，避免把超大文件整份塞进内存。
/// 4 MB 足够覆盖绝大多数日志、配置与源码；更大的文件由滚动条浏览前 4 MB。
pub const PREVIEW_TEXT_MAX: usize = 4 * 1024 * 1024;

/// 截断提示的哨兵：后台线程不能调 `t()`，由 `apply_preview_data` 在主线程替换成译文。
const PREVIEW_TRUNCATED_MARK: &str = "\u{1}preview_truncated";

/// 取文本文件全文（预览与快速查看共用）。
pub fn preview_snippet(path: &Path) -> String {
    read_snippet(path)
}

/// 取文本文件全文（非 UTF-8 时给一句提示）。
fn read_snippet(path: &Path) -> String {
    let Ok(f) = std::fs::File::open(path) else {
        return "（无法读取内容）".to_string();
    };
    let mut buf = Vec::new();
    // 多取 1 字节判断是否被截断；read_to_end 保证短读不会漏内容。
    let mut limited = f.take((PREVIEW_TEXT_MAX + 1) as u64);
    if limited.read_to_end(&mut buf).is_err() {
        return "（无法读取内容）".to_string();
    }
    let truncated = buf.len() > PREVIEW_TEXT_MAX;
    if truncated {
        buf.truncate(PREVIEW_TEXT_MAX);
    }
    // 上限处可能恰好截在 UTF-8 多字节字符中间：回退到合法边界，别误判成非文本。
    if let Err(e) = std::str::from_utf8(&buf) {
        buf.truncate(e.valid_up_to());
    }
    match String::from_utf8(buf) {
        Ok(s) if s.trim().is_empty() => "（空文件）".to_string(),
        // 含 NUL 视为二进制；其余按文本展示。
        Ok(s) if s.contains('\0') => "（不是文本文件）".to_string(),
        Ok(mut s) => {
            if truncated {
                s.push_str("\n\n");
                s.push_str(PREVIEW_TRUNCATED_MARK);
            }
            s
        }
        Err(_) => "（不是文本文件）".to_string(),
    }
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
    pub owner: String,
    pub permissions: String,
    pub size_text: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    /// 目录内的文件数；文件为 None。统计有上限，超出时 `count_truncated` 为真。
    pub item_count: Option<usize>,
    pub count_truncated: bool,
    pub volume: String,
    pub free_text: String,
    pub total_text: String,
    pub total_bytes: u64,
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
    let mut attrs: Vec<&str> = Vec::new();
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
        };
        let w: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let a = unsafe { GetFileAttributesW(w.as_ptr()) };
        if a != INVALID_FILE_ATTRIBUTES {
            if a & 0x1 != 0 {
                attrs.push("只读")
            }
            if a & 0x2 != 0 {
                attrs.push("隐藏")
            }
            if a & 0x4 != 0 {
                attrs.push("系统")
            }
            if a & 0x20 != 0 {
                attrs.push("存档")
            }
            if a & 0x100 != 0 {
                attrs.push("临时文件")
            }
            if a & 0x400 != 0 {
                attrs.push("压缩")
            }
            if a & 0x800 != 0 {
                attrs.push("加密")
            }
        }
    }
    #[cfg(not(windows))]
    {
        // POSIX 没有「系统 / 存档」这套位，能对得上话的只有写权限和点号开头的隐藏约定。
        if md.permissions().readonly() {
            attrs.push("只读")
        }
        if name.starts_with('.') {
            attrs.push("隐藏")
        }
    }
    const COUNT_CAP: usize = 20000;
    let (files, bytes) = if is_dir {
        count_tree(&path, COUNT_CAP)
    } else {
        (0, md.len())
    };
    let count_truncated = is_dir && files >= COUNT_CAP;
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
        attrs: if attrs.is_empty() {
            "常规".to_string()
        } else {
            attrs.join("、")
        },
        owner: crate::fs::entry::owner_of(&path, &md),
        permissions: crate::fs::entry::permissions_of(&md),
        size_text: crate::fs::format::human_size(bytes, false),
        size_bytes: bytes,
        is_dir,
        item_count: is_dir.then_some(files),
        count_truncated,
        volume,
        free_text: crate::fs::format::human_size(free, false),
        total_text: crate::fs::format::human_size(total, false),
        total_bytes: total,
        path,
    })
}

/// 目录统计（文件数 + 字节数），带上限避免超大目录卡住对话框。
/// 用 `file_type()` 而不是 `metadata()` 判目录：符号链接指向祖先时会形成环。
fn count_tree(path: &Path, cap: usize) -> (usize, u64) {
    let mut stack = vec![(path.to_path_buf(), 0u32)];
    let mut visited = HashSet::new();
    visited.insert(path.to_path_buf());
    let (mut n, mut bytes) = (0usize, 0u64);
    while let Some((dir, depth)) = stack.pop() {
        if depth > 64 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for de in rd.flatten() {
            if n >= cap {
                return (n, bytes);
            }
            let Ok(ft) = de.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let Ok(md) = de.metadata() else { continue };
            if ft.is_dir() {
                let child = de.path();
                if visited.insert(child.clone()) {
                    stack.push((child, depth + 1));
                }
            } else {
                n += 1;
                bytes += md.len();
            }
        }
    }
    (n, bytes)
}

pub fn purge_request() -> Option<Vec<PathBuf>> {
    peek(|m| m.purge.clone())
}

/// 冲突对话框里待决的条目（源路径 → 目标路径）。
static CONFLICT_NAME: MainLazy<RefCell<Option<MutableState<String>>>> =
    MainLazy::new(|| RefCell::new(None));
static CONFLICT_NAME_KEY: MainLazy<RefCell<Option<String>>> =
    MainLazy::new(|| RefCell::new(None));

/// 冲突输入框：换了一组冲突目标就重置成目标文件名，同组内保留用户的修改。
pub fn conflict_name_for(dst: &Path, default: &str) -> MutableState<String> {
    let key = dst.to_string_lossy().into_owned();
    let changed = CONFLICT_NAME_KEY.with(|k| {
        let mut k = k.borrow_mut();
        if k.as_deref() != Some(key.as_str()) {
            *k = Some(key);
            true
        } else {
            false
        }
    });
    let st = CONFLICT_NAME.with(|r| {
        let mut r = r.borrow_mut();
        *r.get_or_insert_with(|| mutableStateOf(String::new()))
    });
    if changed {
        st.set(default.to_string());
    }
    st
}

pub fn conflict_entries() -> Vec<(PathBuf, PathBuf)> {
    peek(|m| {
        m.conflict
            .as_ref()
            .map(|c| c.items.clone())
            .unwrap_or_default()
    })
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
                Glyph::Computer
            } else if let Some((kf, _)) = places::quick_access()
                .into_iter()
                .find(|(_, q)| places::same_path(q, &p))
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
        let p = tab_for(m).path.clone();
        !is_this_pc(&p) && places::parent_dir(&p).is_some()
    })
}

/// 状态栏左侧：项目数 / 搜索结果 / 加载与错误提示。
pub fn status_text() -> String {
    peek(|m| {
        let tab = tab_for(m);
        if let Some(s) = &tab.search {
            // 说明搜索范围，否则用户会以为结果只来自当前这一层。
            let scope = s
                .root
                .to_string_lossy()
                .trim_end_matches(['/', '\\'])
                .to_string();
            let total = s.hits.len();
            let shown = tab.row_count();
            let filtered = if shown == total {
                String::new()
            } else {
                format!("（共 {total} 项，已筛选）")
            };
            return format!(
                "在 {scope} 中搜索：{shown} 项{filtered}（已扫描 {} 个目录）{}",
                s.scanned,
                if s.done { "" } else { "，正在搜索…" }
            );
        }
        let total = tab
            .entries
            .iter()
            .filter(|e| !e.hidden || m.show_hidden)
            .count();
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
        let tab = tab_for(m);
        let n = tab.selected.len();
        if n == 0 {
            return String::new();
        }
        if n == 1 {
            let p = tab.selected.iter().next().cloned().unwrap_or_default();
            // 用列表里的显示名（虚拟条目「桌面」而不是路径尾的 "Desktop"）。
            let entry = tab.entries.iter().find(|e| e.path == p);
            let name = entry.map(|e| e.name.clone()).unwrap_or_else(|| {
                p.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.to_string_lossy().into_owned())
            });
            let mut parts = vec![format!("{name} 已选中")];
            // 全部取扫描时缓存的条目数据：状态栏每次重组都不再额外 stat 磁盘。
            let size = entry
                .filter(|e| e.size_known)
                .map(|e| crate::fs::format::human_size(e.size, false))
                .unwrap_or_default();
            if !size.is_empty() {
                parts.push(size);
            }
            let created = entry
                .filter(|e| e.created_ms > 0)
                .map(|e| crate::fs::format::format_mtime(e.created_ms))
                .unwrap_or_default();
            if !created.is_empty() {
                parts.push(format!("创建 {created}"));
            }
            let owner = entry.map(|e| e.owner.clone()).unwrap_or_default();
            if !owner.is_empty() {
                parts.push(format!("所有者 {owner}"));
            }
            return parts.join(" · ");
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
        let p = tab_for(m).path.clone();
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

/// 当前标签页的稳定 id（视图层按它隔离滚动位置等临时现场）。
pub fn active_tab_id() -> u64 {
    peek_tab(|t| t.id)
}

pub fn tab_title(i: usize) -> String {
    peek(|m| m.tabs.get(i).map(Tab::title).unwrap_or_default())
}

pub fn tab_id(i: usize) -> Option<u64> {
    peek(|m| m.tabs.get(i).map(|t| t.id))
}

pub fn current_path() -> PathBuf {
    peek_tab(|t| t.path.clone())
}

pub fn row_count() -> usize {
    peek_tab(|t| t.row_count())
}

pub fn row_entry(i: usize) -> Option<FsEntry> {
    peek_tab(|t| t.row(i).cloned())
}

pub fn row_is_selected(i: usize) -> bool {
    peek_tab(|t| t.row(i).is_some_and(|e| t.is_selected(&e.path)))
}

pub fn row_is_focused(i: usize) -> bool {
    peek_tab(|t| t.row(i).is_some_and(|e| t.focus.as_ref() == Some(&e.path)))
}

/// 路径 → 可见行下标。
pub fn row_of(p: &Path) -> Option<usize> {
    peek_tab(|t| t.index_of(p))
}

/// 焦点行下标（无焦点时 0，供键盘导航与菜单兜底）。
pub fn focus_row_index() -> usize {
    peek(|m| {
        let tab = tab_for(m);
        tab.focus
            .as_ref()
            .and_then(|p| tab.index_of(p))
            .unwrap_or(0)
    })
}

/// 当前焦点变化是否来自键盘导航，决定是否要把焦点行滚进视口。
pub fn focus_scroll() -> bool {
    peek(|m| m.focus_scroll)
}

pub fn rename_path() -> Option<PathBuf> {
    peek_tab(|t| t.renaming.clone())
}

/// 兼容仍按下标取行的调用；改名态本身按路径存储，重排后这里会解析到新位置。
pub fn rename_row() -> Option<usize> {
    peek_tab(|t| t.renaming.as_deref().and_then(|p| t.index_of(p)))
}

pub fn selected_count() -> usize {
    peek_tab(|t| t.selected.len())
}

/// 当前选中的路径（按可见行顺序），供“打开方式”等批量动作使用。
pub fn selected_paths() -> Vec<PathBuf> {
    peek_tab(|t| {
        (0..t.row_count())
            .filter_map(|i| t.row(i))
            .filter(|e| t.selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect()
    })
}

/// 打开方式对话框的只读快照。
pub fn open_with_snapshot() -> Option<OpenWithReq> {
    peek(|m| m.open_with.clone())
}

/// 校验和结果对话框的只读快照。
pub fn hash_snapshot() -> Option<HashDialog> {
    peek(|m| m.hashes.clone())
}

/// 右键菜单的只读快照。
pub fn menu_snapshot() -> MenuState {
    peek(|m| m.menu.clone())
}

pub fn view_mode() -> ViewMode {
    peek_tab(|t| t.view_mode)
}

/// 侧栏导航树：某节点在当前标签页里是否展开（每个标签页各自一套，互不共用）。
pub fn tree_is_expanded(p: &Path) -> bool {
    peek_tab(|t| t.tree_expanded.contains(p))
}

pub fn sort_spec() -> SortSpec {
    peek_tab(|t| t.sort)
}

pub fn query() -> String {
    peek_tab(|t| t.query.clone())
}

pub fn is_loading() -> bool {
    peek_tab(|t| t.loading)
}

pub fn error_text() -> Option<String> {
    peek_tab(|t| t.error.clone())
}

pub fn can_back() -> bool {
    peek_tab(|t| !t.back.is_empty())
}

pub fn can_forward() -> bool {
    peek_tab(|t| !t.forward.is_empty())
}

/// 后退历史（最近访问的在前）。
pub fn back_paths() -> Vec<PathBuf> {
    peek_tab(|t| t.back.iter().rev().cloned().collect())
}

/// 前进历史（最近访问的在前）。
pub fn forward_paths() -> Vec<PathBuf> {
    peek_tab(|t| t.forward.clone())
}

/// 当前列表是否来自递归搜索结果（而非目录内容）。
pub fn in_search() -> bool {
    peek_tab(|t| t.search.is_some())
}

/// 递归搜索仍在后台跑。
pub fn search_running() -> bool {
    peek_tab(|t| t.search.as_ref().is_some_and(|s| !s.done))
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

/// 最近访问路径（最新在前，最多 12 条）。
pub fn recent_paths() -> Vec<PathBuf> {
    peek(|m| m.recent.clone())
}

pub fn props_path() -> Option<PathBuf> {
    peek(|m| m.props.clone())
}

/// 传输进度快照：`(已完成字节, 总字节, 当前文件)`。
pub fn progress_snapshot() -> Option<(u64, u64, String)> {
    peek(|m| {
        m.progress
            .as_ref()
            .map(|p| (p.done, p.total, p.current.clone()))
    })
}

/// 进度对话框用的完整快照（含复制/移动种类）。
pub fn progress_state() -> Option<Progress> {
    peek(|m| m.progress.clone())
}

/// 是否有模态浮层打开：raw 输入层用它阻止按键穿透到背后的列表。
/// 右键菜单是视图侧状态，由调用方另外与 `menu::is_open()` 合并。
pub fn modal_open() -> bool {
    peek(|m| {
        m.quick_look.is_some()
            || m.props.as_ref().is_some_and(|p| p.exists())
            || m.open_with.is_some()
            || m.hashes.is_some()
            || m.conflict.is_some()
            || m.purge.is_some()
    })
}

/// Esc 这一层有没有东西可退：视图用它决定要不要吃掉按键，改状态仍归归约。
pub fn can_escape() -> bool {
    peek(|m| {
        m.quick_look.is_some()
            || m.props.is_some()
            || m.open_with.is_some()
            || m.hashes.is_some()
            || m.conflict.is_some()
            || m.purge.is_some()
            || m.address_edit
            || tab_for(m).renaming.is_some()
            || !tab_for(m).query.is_empty()
            || tab_for(m).search.is_some()
    })
}

pub fn address_edit() -> bool {
    peek(|m| m.address_edit)
}

pub fn address_text() -> String {
    peek(|m| m.address_text.clone())
}

/// 属性面板/预览用：某路径的条目信息（虚拟页条目也能取到）。
pub fn entry_at(path: &Path) -> Option<FsEntry> {
    peek(|m| {
        let tab = tab_for(m);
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
    peek_tab(|t| t.is_selected(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_CONFIG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    #[test]
    fn preview_snippet_reads_whole_file_and_marks_truncation() {
        let _guard = UI_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "filemgr-snippet-{}-{}",
            std::process::id(),
            TEST_CONFIG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);

        let small = dir.join("small.txt");
        std::fs::write(&small, "line\n".repeat(2000)).unwrap();
        let s = preview_snippet(&small);
        assert!(s.len() > 4096, "超过 4 KB 的文件不应再被截断");
        assert!(!s.contains(PREVIEW_TRUNCATED_MARK));

        let big = dir.join("big.txt");
        std::fs::write(&big, vec![b'x'; PREVIEW_TEXT_MAX + 100]).unwrap();
        let s = preview_snippet(&big);
        assert!(s.ends_with(PREVIEW_TRUNCATED_MARK), "超大文件应带截断哨兵");
        assert!(!s.contains('\0'));

        PREVIEW_META.with(|p| {
            *p.borrow_mut() = Some(PreviewMeta {
                path: big.clone(),
                kind: crate::fs::entry::Glyph::Text,
                is_link: false,
                type_name: String::new(),
                size_text: String::new(),
                mtime: 0,
                image: None,
                text: Some("正在生成预览…".to_string()),
            });
        });
        apply_preview_data(&big, crate::fs::preview::PreviewData::Text { text: s });
        let resolved = preview_meta().unwrap().text.unwrap();
        assert!(resolved.contains("仅显示前 4 MB"));
        assert!(!resolved.contains(PREVIEW_TRUNCATED_MARK));
        PREVIEW_META.with(|p| *p.borrow_mut() = None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct TestConfigDir(PathBuf);

    impl Drop for TestConfigDir {
        fn drop(&mut self) {
            *TEST_CONFIG_DIR.lock().unwrap() = None;
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn set_test_config_dir() -> TestConfigDir {
        let seq = TEST_CONFIG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("filemgr-config-{}-{seq}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::remove_file(dir.join("config.tsv"));
        *TEST_CONFIG_DIR.lock().unwrap() = Some(dir.clone());
        TestConfigDir(dir)
    }

    #[test]
    fn preview_state_round_trips_through_config() {
        let _guard = UI_TEST_LOCK.lock().unwrap();
        let _cfg = set_test_config_dir();
        assert!(!preview_default());
        save_preview_open(true);
        assert_eq!(config_get("preview").as_deref(), Some("1"));
        assert!(preview_default());
        save_preview_open(false);
        assert_eq!(config_get("preview").as_deref(), Some("0"));
        assert!(!preview_default());
    }

    #[test]
    fn liquid_glass_toggle_drives_framework_switch_and_config() {
        let _guard = UI_TEST_LOCK.lock().unwrap();
        let _cfg = set_test_config_dir();
        let before = rustmp::material3::prelude::liquidGlassEnabled();
        save_liquid_glass(true);
        assert_eq!(config_get("glass").as_deref(), Some("1"));
        assert!(liquid_glass_default());
        assert!(rustmp::material3::prelude::liquidGlassEnabled());
        save_liquid_glass(false);
        assert_eq!(config_get("glass").as_deref(), Some("0"));
        assert!(!rustmp::material3::prelude::liquidGlassEnabled());
        // 恢复测试前状态，别影响同一进程里的其它用例。
        rustmp::material3::prelude::setLiquidGlass(before);
    }

    #[test]
    fn archive_nodes_toggle_per_archive() {
        let _guard = UI_TEST_LOCK.lock().unwrap();
        clear_archive_nodes(None);
        let a = Path::new("/tmp/a.zip");
        let b = Path::new("/tmp/b.zip");
        assert!(!archive_node_expanded(a, "doc"));
        toggle_archive_node(a, "doc".into());
        assert!(archive_node_expanded(a, "doc"));
        assert!(!archive_node_expanded(b, "doc"));
        clear_archive_nodes(Some(a));
        assert!(!archive_node_expanded(a, "doc"));
    }

    #[test]
    fn archive_selection_supports_single_toggle_and_range() {
        let _guard = UI_TEST_LOCK.lock().unwrap();
        clear_archive_selection(None);
        let a = Path::new("/tmp/a.zip");
        let b = Path::new("/tmp/b.zip");

        // 单选：清掉别的包的选中项。
        archive_select_only(a, "usr", true);
        assert!(archive_node_selected(a, "usr"));
        assert!(!archive_node_selected(b, "usr"));

        // Ctrl 切换：不影响其它条目。
        archive_toggle_selected(a, "etc", false);
        assert!(archive_node_selected(a, "usr"));
        assert!(archive_node_selected(a, "etc"));
        archive_toggle_selected(a, "etc", false);
        assert!(!archive_node_selected(a, "etc"));

        // Shift 连选：从锚点到目标行取区间。
        let rows = vec![
            ("usr".to_string(), true),
            ("bin".to_string(), false),
            ("etc".to_string(), false),
        ];
        archive_select_only(a, "usr", true);
        archive_select_range(a, &rows, "etc");
        assert!(archive_node_selected(a, "usr"));
        assert!(archive_node_selected(a, "bin"));
        assert!(archive_node_selected(a, "etc"));

        // 选中的条目带上是否目录，解包时要靠它补建目录。
        let picked = archive_selected_nodes(a);
        assert_eq!(picked.len(), 3);
        assert!(picked.iter().any(|(k, d)| k == "usr" && *d));
        assert!(picked.iter().any(|(k, d)| k == "bin" && !*d));

        clear_archive_selection(None);
        assert!(!archive_node_selected(a, "usr"));
    }

    #[test]
    fn preview_archive_selection_follows_focused_archive() {
        let _guard = UI_TEST_LOCK.lock().unwrap();
        let archive = PathBuf::from("/tmp/a.zip");
        let other = PathBuf::from("/tmp/b.zip");
        clear_archive_selection(None);
        ARCHIVE_PREVIEW.with(|a| {
            *a.borrow_mut() = Some(crate::fs::archive::ArchivePreview {
                path: archive.clone(),
                nodes: Vec::new(),
                total: 0,
                count: 0,
                truncated: false,
                error: None,
            })
        });
        PREVIEW_META.with(|p| {
            *p.borrow_mut() = Some(PreviewMeta {
                path: archive.clone(),
                kind: crate::fs::entry::Glyph::Archive,
                is_link: false,
                type_name: "压缩文件".into(),
                size_text: "1 KB".into(),
                mtime: 0,
                image: None,
                text: None,
            })
        });

        // 树里没选中条目时，不该抢走中间列表的复制。
        assert!(preview_archive_selection().is_none());

        archive_select_only(&archive, "usr/bin", false);
        let (path, entries) = preview_archive_selection().expect("应接管复制");
        assert_eq!(path, archive);
        assert_eq!(entries, vec![("usr/bin".to_string(), false)]);

        // 焦点跑到别的文件后，上一份预览里的选中项失效。
        PREVIEW_META.with(|p| {
            if let Some(m) = p.borrow_mut().as_mut() {
                m.path = other.clone();
            }
        });
        assert!(preview_archive_selection().is_none());

        // 收拾干净，别影响别的用例。
        ARCHIVE_PREVIEW.with(|a| *a.borrow_mut() = None);
        PREVIEW_META.with(|p| *p.borrow_mut() = None);
        clear_archive_selection(None);
    }
}
