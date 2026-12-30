//! 世界侧的动作。归约只负责「该做什么」，`store` 才是「去做」的地方。
//!
//! 规矩：`Effect` 不许读 `Model`（执行时模型正被可变借用，读一次就 panic），
//! 需要把结果写回状态的一律以回执 `Intent` 的形式重新进门。

use std::path::PathBuf;

use super::intent::{Intent, PendingOp};
use crate::fs::open_with::OpenWithApp;
use crate::fs::ops::{ConflictPolicy, UndoStep};
use crate::state::{ClipKind, Field, ViewMode};

#[derive(Clone, Debug)]
pub enum Effect {
    // ── 后台任务 ────────────────────────────────────────────
    /// 异步读目录。`token` 由模型发号，所以归约期就能把它写进 tab，不等回执。
    ScanDirectory {
        token: u64,
        tab: u64,
        path: PathBuf,
        show_hidden: bool,
    },
    /// 递归搜索。`owner` 是发起它的标签页 id，避免别的标签页搜索把这边取消掉。
    Search {
        token: u64,
        owner: u64,
        root: PathBuf,
        query: String,
        show_hidden: bool,
    },
    /// 取消还在跑的搜索（结果没人收了就得停，否则白烧 CPU）。
    CancelSearch {
        token: u64,
        owner: u64,
    },
    /// 右键「计算大小」。
    DirSize(PathBuf),
    /// 右键「校验和」：后台计算单个文件的摘要，结果经 `HashResult` 回投。
    HashFile {
        path: PathBuf,
        kind: crate::fs::hash::HashKind,
    },
    /// 后台复制 / 移动。
    Transfer {
        id: u64,
        kind: ClipKind,
        items: Vec<PathBuf>,
        dest: PathBuf,
        policy: ConflictPolicy,
    },
    /// 请求暂停指定的后台传输（当前分块写完就停）。
    PauseTransfer {
        id: u64,
    },
    /// 请求继续指定的后台传输。
    ResumeTransfer {
        id: u64,
    },
    /// 请求停止指定的后台传输并清理半成品。
    CancelTransfer {
        id: u64,
    },
    /// 记住应用级默认视图（大图标 / 中图标 / 列表 / 详细信息）。
    SaveViewMode {
        mode: ViewMode,
    },
    /// 记住预览窗格的开关状态，下次启动沿用。
    SavePreview(bool),
    /// 粘贴前先看看目标目录有没有重名（读盘，所以是效果不是归约）。
    CheckConflicts(PendingOp),
    /// 把压缩包内选中的条目解包到暂存目录，供后续复制粘贴。
    StageArchiveItems {
        archive: PathBuf,
        entries: Vec<crate::fs::archive::ExtractEntry>,
        dest: PathBuf,
    },
    /// 弹系统目录选择框；回执走 `Intent::DirectoryPicked`。
    PickDirectory {
        title: String,
    },

    // ── 同步文件操作（结果回投成 Intent）────────────────────
    Rename {
        from: PathBuf,
        name: String,
    },
    Create {
        dir: PathBuf,
        name: String,
        is_dir: bool,
        rename_after: bool,
    },
    DeleteToBin {
        paths: Vec<PathBuf>,
    },
    DeleteForever {
        paths: Vec<PathBuf>,
    },
    RestoreFromBin {
        paths: Vec<PathBuf>,
    },
    EmptyTrash,
    ApplyStep {
        step: UndoStep,
        forward: bool,
    },

    // ── 系统集成 ────────────────────────────────────────────
    /// 用系统关联程序打开（`what` 出现在失败提示里）。
    OpenWithOs {
        path: PathBuf,
        what: &'static str,
    },
    /// 枚举“打开方式”候选程序（读 `.desktop` / 应用目录，所以放效果里）。
    ListOpenWithApps {
        paths: Vec<PathBuf>,
    },
    /// 按用户选择的程序打开一组文件。
    LaunchOpenWith {
        paths: Vec<PathBuf>,
        app: OpenWithApp,
    },
    /// 双击文件时使用已保存的默认程序。
    OpenWithDefault {
        path: PathBuf,
        app_id: String,
    },
    /// 写入按扩展名保存的默认程序。
    SaveOpenWithDefault {
        ext: String,
        app_id: String,
    },
    Reveal(PathBuf),
    OpenTerminal(PathBuf),
    /// 写系统剪贴板，便于与其它应用互拷（外部只认文本路径列表）。
    WriteClipboard(String),

    // ── 窗口 ────────────────────────────────────────────────
    Minimize,
    /// 最大化 / 还原。目标状态由归约从 `Model::maximized` 取，效果自己不读状态。
    SetMaximized(bool),
    Close,
    /// 无边框窗口的圆角等外壳样式（Win11 需要显式要一次）。
    ApplyWindowStyle,

    // ── 视图机械（不参与状态）──────────────────────────────
    /// 编辑框消失后必须主动失焦，否则快捷键全被输入路由吞掉。
    BlurText,
    FocusField(Field),
    /// 行内重命名编辑框的初始内容（同时只有一行在改名，所以是一个全局字段）。
    SetRenameText(String),
    /// 换肤：`revision` 只被外壳子树读，暗色开关得单独推给 `App::content()` 订阅的状态。
    SetDark(bool),
    SetTheme(usize),
    SetLiquidGlass(bool),
    SetLanguage(String),
    /// 地址栏输入框回填模型里的路径（非编辑态）。
    SetAddressText(String),
    /// 提示气泡的自动消失定时器。
    ToastTimer {
        seq: u64,
    },
    /// 传输太快时让进度模态框至少可见一小段时间，到点重投同一条回执。
    DeferTransferFinished {
        intent: Box<Intent>,
        delay_ms: u64,
    },
    /// 还有后台结果没回来：催宿主继续泵帧。
    WakeFrames,
    /// 比较外壳根节点尺寸，变了就补一次重组（改窗口尺寸只触发重排，不触发重组）。
    DetectViewport,
}
