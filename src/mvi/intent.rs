//! 输入词汇表：用户能做的事、后台能发生的事，全部在这里列全。
//!
//! 分成两类：
//! - **动作类**（导航 / 选择 / 文件操作 / 窗口……）由视图里的点击与按键发出。
//! - **回执类**（`ScanChunk` / `TransferFinished` / `Renamed`……）由后台线程或 `Effect`
//!   的执行结果发出，走的是同一个 `dispatch`。
//!
//! 视图永远不许自己改状态，回执也永远不许直接写模型——所以「谁在什么时候改了列表」
//! 只需要在 `reducer.rs` 里搜一个分支就能回答。

use std::path::PathBuf;

use crate::fs::entry::{Category, FsEntry, SortKey};
use crate::fs::hash::HashKind;
use crate::fs::open_with::OpenWithApp;
use crate::ui::menu::MItem;
use crate::fs::ops::{ConflictPolicy, OpMsg, TransferRecord};
use crate::fs::scan::ScanMsg;
use crate::state::{ClipKind, ViewMode};

#[derive(Clone, Debug)]
pub enum Intent {
    /// 进程启动后的第一次归约：把首个标签页的后台扫描发出去。
    Startup,

    // ── 导航 ────────────────────────────────────────────────
    /// 进入某个路径（真实目录、主页 / 此电脑这类虚拟页都算）。
    Navigate(PathBuf),
    /// 双击 / Enter：目录就进去，文件交给系统关联程序。
    Open {
        path: PathBuf,
        is_dir: bool,
    },
    /// 在新标签页里打开一个目录。
    OpenInNewTab(PathBuf),
    /// Enter / Alt+↓：打开焦点行。
    OpenFocused,
    /// Ctrl+F：聚焦工具栏搜索框。
    FocusSearch,
    /// 用系统程序打开这个位置（不带 = 当前目录）；目录也当文件交给系统。
    OpenExternal(Option<PathBuf>),
    /// 打开“打开方式”对话框；空列表表示使用当前选区。
    OpenWith(Vec<PathBuf>),
    /// 候选程序枚举完成，打开对话框。
    OpenWithApps {
        paths: Vec<PathBuf>,
        apps: Vec<OpenWithApp>,
    },
    /// 子菜单里直接选择某个程序打开当前选区。
    OpenWithApp {
        paths: Vec<PathBuf>,
        app: OpenWithApp,
    },
    /// 在对话框里选中某个程序。
    SelectOpenWithApp(usize),
    /// 勾选 / 取消“设为默认”。
    SetOpenWithDefault(bool),
    /// 确认打开方式选择（可同时保存默认程序）。
    ConfirmOpenWith,
    CancelOpenWith,
    /// 在终端里打开这个位置（不带 = 当前目录）。
    OpenTerminal(Option<PathBuf>),
    /// 让系统文件管理器定位到这一项（不带 = 当前目录）。
    Reveal(Option<PathBuf>),
    /// 把路径文本写进系统剪贴板（不带 = 当前目录）。
    CopyPath(Option<PathBuf>),
    /// 把选中项的完整路径（含文件名）写进剪贴板，多项每行一个。
    CopyPaths(Vec<PathBuf>),
    /// 把任意文本写进系统剪贴板（校验和结果等）。
    CopyText(String),
    Back,
    Forward,
    Up,
    /// F5 / 工具栏刷新：丢弃现场，重新读一次当前目录。
    Refresh,
    /// 侧栏树：展开 / 折叠某个节点（只影响树的展开态，不改当前目录）。
    ToggleTree(PathBuf),

    // ── 标签页 ──────────────────────────────────────────────
    NewTab(Option<PathBuf>),
    CloseTab(usize),
    CloseOtherTabs(usize),
    ActivateTab(usize),
    MoveTab {
        from: usize,
        to: usize,
    },

    // ── 列表怎么看 ──────────────────────────────────────────
    /// 点表头：同一个键再点一次翻转升降序。
    SortBy(SortKey),
    SortAscending(bool),
    FoldersFirst(bool),
    SetViewMode(ViewMode),
    /// Ctrl+0 切换到详细信息视图。
    ZoomReset,
    /// 「筛选器」：全部 / 文档 / 图片……
    SetCategory(Category),
    /// 搜索框里的过滤词（视图桥接来的 `Intent`，与回车后的递归搜索是两回事）。
    Query(String),
    /// 搜索框回车：当前目录递归搜索。
    SearchRecursive(String),
    ToggleHidden,
    TogglePreview,
    ToggleDark,
    /// 选择应用级主题（下标对应 `ui::theme::THEMES`）。
    SetTheme(usize),
    /// 开关液态玻璃外观，并写入外部配置。
    SetLiquidGlass(bool),
    /// 切换界面语言（对应 `lang/<locale>.ini`）。
    SetLanguage(String),

    // ── 选择与焦点 ──────────────────────────────────────────
    ClickRow {
        row: usize,
        ctrl: bool,
        shift: bool,
        /// 400ms 内对同一行的第二次点击（双击打开），此时不触发「再次点击进改名」。
        double: bool,
    },
    /// 只选中这一项（右键菜单前的常规预处理）。
    SelectPath(PathBuf),
    /// 只移动焦点、不动选中集：右键已选中的项时保持多选。
    FocusPath(PathBuf),
    ClearSelection,
    /// 滚轮滚动：关闭键盘焦点跟随，让列表保持用户滚到的位置。
    WheelScrolled,
    SelectAll,
    InvertSelection,
    /// 橡皮筋框选。
    Marquee {
        paths: Vec<PathBuf>,
        add: bool,
    },
    MoveFocus {
        delta: i32,
        extend: bool,
        page: bool,
    },
    /// Home / End：焦点落到首 / 末行。
    JumpFocus(usize),
    /// 敲字母跳到下一项（资源管理器的 type-ahead）。
    TypeAhead(char),

    // ── 文本编辑 ────────────────────────────────────────────
    BeginRename(usize),
    /// F2：重命名焦点行。
    RenameFocused,
    /// 提交行内重命名；`name` 是编辑框此刻的内容（编辑缓冲属于视图）。
    CommitRename {
        path: std::path::PathBuf,
        name: String,
    },
    CancelRename,
    BeginAddress,
    /// 结束地址栏编辑；`text` 是输入框此刻的内容，`apply = false` 表示 Esc 放弃。
    EndAddress {
        apply: bool,
        text: String,
    },

    // ── 剪贴板与文件操作 ────────────────────────────────────
    CopySelection {
        cut: bool,
    },
    Paste,
    /// 预览面板：复制压缩包内选中的条目。先解包到暂存目录，再把暂存路径放进剪贴板。
    CopyArchiveSelection {
        archive: PathBuf,
        entries: Vec<crate::fs::archive::ExtractEntry>,
    },
    /// 预览面板：把压缩包内选中的条目复制到指定目录（先弹目录选择框）。
    CopyArchiveSelectionTo {
        archive: PathBuf,
        entries: Vec<crate::fs::archive::ExtractEntry>,
    },
    /// 目录选择框的回执：`None` 表示用户取消。
    DirectoryPicked {
        dir: Option<PathBuf>,
    },
    /// 压缩包解包回执：成功带暂存路径，失败带词典 key。
    ArchiveStaged {
        items: Vec<PathBuf>,
        error: Option<String>,
    },
    /// 视图内拖放：把 `items` 移动到 / 复制到 `dest`，不碰应用内剪贴板。
    DropItems {
        kind: ClipKind,
        items: Vec<PathBuf>,
        dest: PathBuf,
    },
    /// 粘贴前的冲突检查回执。
    ConflictsChecked {
        op: PendingOp,
        conflicts: Vec<(PathBuf, PathBuf)>,
    },
    Delete {
        permanent: bool,
    },
    /// 回收站：还原选中项。
    RestoreFromBin,
    /// 回收站：清空。
    EmptyTrash,
    NewFolder,
    NewFile {
        name: String,
    },
    Properties(Option<PathBuf>),
    CloseProperties,
    QuickLook,
    /// 递归算目录大小；空列表表示「当前选中的那些」。
    ComputeSize(Vec<PathBuf>),
    /// 右键「校验和」：后台计算选中文件的 MD5 / SHA-256。
    ComputeHash {
        paths: Vec<PathBuf>,
        kind: HashKind,
    },
    /// 关闭校验和结果对话框。
    CloseHash,
    Undo,
    Redo,
    /// 打开右键菜单；菜单项由 UI 构造后放进模型。
    OpenMenu {
        pos: (f32, f32),
        sections: Vec<Vec<MItem>>,
    },
    CloseMenu,
    /// Esc 逐层退出浮层 / 编辑态 / 搜索词。
    Escape,
    DismissToast,

    // ── 对话框 ──────────────────────────────────────────────
    ResolveConflict(ConflictPolicy),
    CancelConflict,
    AnswerPurge(bool),

    // ── 窗口 ────────────────────────────────────────────────
    MinimizeWindow,
    ToggleMaximize,
    CloseWindow,
    /// 系统回报的真实最大化状态。
    WindowMaximized(bool),

    // ── 帧泵与外壳 ──────────────────────────────────────────
    /// 每帧注入一次：让归约决定要不要补重组、要不要催帧。
    FrameTick,
    /// 外壳首帧画好了，可以设置窗口外壳样式（无边框圆角之类）。
    ShellReady,

    // ── 后台回执 ────────────────────────────────────────────
    ScanChunk {
        token: u64,
        path: PathBuf,
        entries: Vec<FsEntry>,
        done: bool,
        error: Option<String>,
    },
    DirSize {
        path: PathBuf,
        size: u64,
    },
    HashResult {
        path: PathBuf,
        kind: HashKind,
        value: Result<String, String>,
    },
    SearchHits {
        token: u64,
        hits: Vec<FsEntry>,
        done: bool,
        scanned: u64,
    },
    TransferProgress {
        id: u64,
        done: u64,
        total: u64,
        current: String,
    },
    TransferFinished {
        id: u64,
        ok: usize,
        errors: Vec<String>,
        records: Vec<TransferRecord>,
        cancelled: bool,
    },
    /// 用户点进度对话框的暂停按钮。
    PauseTransfer {
        id: u64,
    },
    /// 用户点进度对话框的继续按钮。
    ResumeTransfer {
        id: u64,
    },
    /// 用户点进度对话框的中止按钮：停止并清理半成品。
    CancelTransfer {
        id: u64,
    },

    // ── 同步效果的回执 ──────────────────────────────────────
    Renamed {
        from: PathBuf,
        result: Result<PathBuf, String>,
    },
    Created {
        result: Result<PathBuf, String>,
        is_dir: bool,
        /// 新建完就地进入行内重命名（「新建文件夹」的行为）。
        rename_after: bool,
    },
    DeletedToBin {
        result: Result<usize, String>,
        count: usize,
    },
    DeletedForever {
        result: Result<usize, String>,
        count: usize,
    },
    RestoredFromBin {
        result: Result<usize, String>,
        count: usize,
    },
    EmptiedTrash {
        result: Result<usize, String>,
    },
    StepApplied {
        result: Result<usize, String>,
        forward: bool,
    },
    /// 系统程序 / 资源管理器 / 终端调用失败，`what` 用于拼提示文案。
    ExternalDone {
        what: &'static str,
        result: Result<(), String>,
    },
    /// 提示气泡定时器到期；代次对不上说明期间又弹过新的，忽略。
    ToastExpired {
        seq: u64,
    },
}

/// 等待执行的粘贴操作（冲突对话框回答后才跑）。
#[derive(Clone, Debug)]
pub struct PendingOp {
    pub kind: ClipKind,
    pub items: Vec<PathBuf>,
    pub dest: PathBuf,
}

impl From<ScanMsg> for Intent {
    fn from(msg: ScanMsg) -> Self {
        match msg {
            ScanMsg::Chunk {
                token,
                path,
                entries,
                done,
                error,
            } => Intent::ScanChunk {
                token,
                path,
                entries,
                done,
                error,
            },
            ScanMsg::DirSize { path, size } => Intent::DirSize { path, size },
            ScanMsg::Hash { path, kind, value } => Intent::HashResult { path, kind, value },
            ScanMsg::Search {
                token,
                hits,
                done,
                scanned,
            } => Intent::SearchHits {
                token,
                hits,
                done,
                scanned,
            },
        }
    }
}

impl From<OpMsg> for Intent {
    fn from(msg: OpMsg) -> Self {
        match msg {
            OpMsg::Progress {
                id,
                done_bytes,
                total_bytes,
                current,
            } => Intent::TransferProgress {
                id,
                done: done_bytes,
                total: total_bytes,
                current,
            },
            OpMsg::Finished {
                id,
                ok,
                errors,
                records,
                cancelled,
            } => Intent::TransferFinished {
                id,
                ok,
                errors,
                records,
                cancelled,
            },
        }
    }
}
