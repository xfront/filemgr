//! 文件操作：复制 / 移动 / 重命名 / 删除 / 新建，全部在后台线程执行并回报进度。
//!
//! 复制引擎参考 rustyfiles 的做法：先建好目录树，再把所有文件摊平成任务队列，
//! 由多个线程并发搬运（小文件分散在不同目录时收益明显）；大文件本身受磁盘限制。

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(windows)]
use std::sync::OnceLock;

use rustmp::runtime::prelude::{CancelToken, spawnBlockingCancellable};

/// 大文件每积累 4 MiB 报一次进度：消息量可控，肉眼也不会看到进度条卡住。
const PROGRESS_STEP: u64 = 4 * 1024 * 1024;
const COPY_BUF: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictPolicy {
    /// 跳过目标同名项。
    Skip,
    /// 覆盖。
    Overwrite,
    /// 保留两者（`名称 - 副本.ext`）。
    KeepBoth,
    /// 用对话框里输入的名称精确落地；已存在则覆盖并备份，同批次撞名自动避让。
    CustomName(String),
}

#[derive(Clone, Debug)]
pub enum OpMsg {
    Progress {
        id: u64,
        done_bytes: u64,
        total_bytes: u64,
        current: String,
    },
    Finished {
        id: u64,
        ok: usize,
        errors: Vec<String>,
        /// 真正落地的项目（含改名后的目标与覆盖前的备份），撤销栈据此构造。
        records: Vec<TransferRecord>,
        /// 是否被用户取消：取消的部分不进撤销栈，移动也不删源。
        cancelled: bool,
    },
}

static INBOX: Mutex<Vec<OpMsg>> = Mutex::new(Vec::new());

type PauseFlag = Arc<(Mutex<bool>, Condvar)>;

/// 一次传输的控制柄：取消来自框架的 `CancelToken`，暂停/恢复用条件变量唤醒 worker。
#[derive(Clone, Debug)]
struct TransferControl {
    cancel: CancelToken,
    pause: PauseFlag,
}

impl TransferControl {
    fn new_pause() -> PauseFlag {
        Arc::new((Mutex::new(false), Condvar::new()))
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    #[cfg(test)]
    fn is_paused(&self) -> bool {
        *self.pause.0.lock().unwrap()
    }

    fn pause(&self) {
        *self.pause.0.lock().unwrap() = true;
    }

    fn resume(&self) {
        let (lock, cv) = &*self.pause;
        *lock.lock().unwrap() = false;
        cv.notify_all();
    }

    /// 中止：唤醒暂停中的 worker，让它们立即退出并清理半成品。
    fn stop(&self) {
        self.cancel.cancel();
        self.resume();
    }

    fn wait_if_paused(&self) {
        let (lock, cv) = &*self.pause;
        let mut paused = lock.lock().unwrap();
        while *paused && !self.cancel.is_cancelled() {
            paused = cv.wait(paused).unwrap();
        }
    }
}

/// 进行中的传输控制柄：UI 侧按 id 取出暂停 / 恢复 / 中止。
static CONTROLS: Mutex<Vec<(u64, TransferControl)>> = Mutex::new(Vec::new());

/// 请求中止某次传输。后台正在写的那一块写完后停下，已落地的文件保留。
pub fn cancel(id: u64) {
    if let Some(control) = find_control(id) {
        control.stop();
    }
}

/// 暂停传输：worker 在当前分块边界停下，已经写出的内容保留。
pub fn pause_transfer(id: u64) {
    if let Some(control) = find_control(id) {
        control.pause();
    }
}

/// 继续传输：唤醒所有停在分块边界的 worker。
pub fn resume_transfer(id: u64) {
    if let Some(control) = find_control(id) {
        control.resume();
    }
}

fn find_control(id: u64) -> Option<TransferControl> {
    CONTROLS
        .lock()
        .unwrap()
        .iter()
        .find(|(op_id, _)| *op_id == id)
        .map(|(_, c)| c.clone())
}

fn register_control(id: u64, control: TransferControl) {
    CONTROLS.lock().unwrap().push((id, control));
}

fn take_control(id: u64) -> Option<TransferControl> {
    let mut controls = CONTROLS.lock().unwrap();
    let pos = controls.iter().position(|(op_id, _)| *op_id == id)?;
    Some(controls.remove(pos).1)
}

fn push(msg: OpMsg) {
    INBOX.lock().unwrap().push(msg);
    rustmp::runtime::prelude::postMainFromThread(|| {});
}

pub fn drain() -> Vec<OpMsg> {
    std::mem::take(&mut *INBOX.lock().unwrap())
}

/// 一次传输中真正落地的项目。
#[derive(Clone, Debug)]
pub struct TransferRecord {
    pub src: PathBuf,
    /// 冲突改名（如「- 副本」）后的实际目标。
    pub dst: PathBuf,
    /// 覆盖前保存的原目标备份。
    pub backup: Option<PathBuf>,
    /// 源项是否已被移动走。
    pub moved: bool,
}

/// 覆盖类操作需要额外记住原件，撤销时才能把它还回来。
#[derive(Clone, Debug)]
pub struct OverwriteRecord {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub backup: PathBuf,
    pub moved: bool,
}

/// 撤销/重做栈里的一步：既能正向重放，也能反向回退。
#[derive(Clone, Debug)]
pub enum UndoStep {
    /// (原名, 新名)
    Renames(Vec<(PathBuf, PathBuf)>),
    /// (源, 目标)
    Moves(Vec<(PathBuf, PathBuf)>),
    /// 新建的项 (路径, 是否目录)
    Creates(Vec<(PathBuf, bool)>),
    /// 复制的项 (源, 目标)
    Copies(Vec<(PathBuf, PathBuf)>),
    /// 覆盖的项：撤销时移走新文件并还原备份。
    Overwrites(Vec<OverwriteRecord>),
    /// 一次传输里混合了多种结果。
    Batch(Vec<UndoStep>),
}

impl UndoStep {
    /// 从实际落地结果构造撤销步骤；全被跳过时没有可撤销的东西。
    pub fn from_records(records: &[TransferRecord]) -> Option<Self> {
        let mut copies = Vec::new();
        let mut moves = Vec::new();
        let mut overwrites = Vec::new();
        for r in records {
            if let Some(backup) = &r.backup {
                overwrites.push(OverwriteRecord {
                    src: r.src.clone(),
                    dst: r.dst.clone(),
                    backup: backup.clone(),
                    moved: r.moved,
                });
            } else if r.moved {
                moves.push((r.src.clone(), r.dst.clone()));
            } else {
                copies.push((r.src.clone(), r.dst.clone()));
            }
        }
        let mut steps = Vec::new();
        if !copies.is_empty() {
            steps.push(Self::Copies(copies));
        }
        if !moves.is_empty() {
            steps.push(Self::Moves(moves));
        }
        if !overwrites.is_empty() {
            steps.push(Self::Overwrites(overwrites));
        }
        match steps.len() {
            0 => None,
            1 => Some(steps.pop().unwrap()),
            _ => Some(Self::Batch(steps)),
        }
    }

    /// `forward = true` 重放操作，`false` 回退操作。
    pub fn apply(&self, forward: bool) -> Result<usize, String> {
        let mut n = 0usize;
        match self {
            Self::Copies(v) => {
                for (src, dst) in v {
                    // 复制的源永远不能被回退删掉，撤销只移走实际落地的副本。
                    if forward {
                        copy_tree(src, dst)?;
                    } else {
                        remove_any(dst)?;
                    }
                    n += 1;
                }
            }
            Self::Renames(v) | Self::Moves(v) => {
                for (a, b) in v {
                    let (src, dst) = if forward { (a, b) } else { (b, a) };
                    move_any(src, dst)?;
                    n += 1;
                }
            }
            Self::Overwrites(v) => {
                for r in v {
                    if forward {
                        if r.dst.exists() {
                            backup_tree(&r.dst, &r.backup)?;
                        }
                        if r.moved {
                            copy_tree(&r.src, &r.dst)?;
                            remove_any(&r.src)?;
                        } else {
                            copy_tree(&r.src, &r.dst)?;
                        }
                    } else {
                        if r.moved && r.dst.exists() {
                            // 移动撤销先把源还回去，再把原目标覆盖回来。
                            copy_tree(&r.dst, &r.src)?;
                        }
                        restore_backup(&r.backup, &r.dst)?;
                    }
                    n += 1;
                }
            }
            Self::Batch(v) => {
                let mut applied: Vec<UndoStep> = Vec::new();
                for step in v {
                    match step.apply(forward) {
                        Ok(count) => {
                            n += count;
                            applied.push(step.clone());
                        }
                        Err(e) => {
                            // 半途失败要把已做的子步逆序回滚，避免留下半撤销状态。
                            for done in applied.iter().rev() {
                                let _ = done.apply(!forward);
                            }
                            return Err(e);
                        }
                    }
                }
            }
            Self::Creates(v) => {
                for (p, is_dir) in v {
                    if forward {
                        if *is_dir {
                            fs::create_dir_all(p).map_err(|e| e.to_string())?;
                        } else {
                            ensure_parent(p)?;
                            fs::write(p, b"").map_err(|e| e.to_string())?;
                        }
                    } else {
                        remove_any(p)?;
                    }
                    n += 1;
                }
            }
        }
        Ok(n)
    }
}

fn remove_any(p: &Path) -> Result<(), String> {
    if p.is_dir() {
        fs::remove_dir_all(p).map_err(|e| e.to_string())
    } else if p.exists() {
        fs::remove_file(p).map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

/// 先尝试原子 rename；跨卷或目标已存在时退回复制+删除，并且绝不静默覆盖目标。
fn move_any(src: &Path, dst: &Path) -> Result<(), String> {
    ensure_parent(dst)?;
    let dst = if dst.exists() { unique_path(dst) } else { dst.to_path_buf() };
    match fs::rename(src, &dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_tree(src, &dst)?;
            remove_any(src)
        }
    }
}

/// 同步递归复制（撤销/重做用，规模通常很小）。
pub fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for de in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            copy_tree(&de.path(), &dst.join(de.file_name()))?;
        }
        Ok(())
    } else {
        copy_file(src, dst, |_| {}, || false).map(|_| ())
    }
}

fn ensure_parent(p: &Path) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 覆盖备份放在应用数据目录，不跟回收站混在一起。
fn backup_dir() -> PathBuf {
    user_data_dir()
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("Undo")
}

fn backup_tree(src: &Path, dst: &Path) -> Result<(), String> {
    if dst.exists() {
        remove_any(dst)?;
    }
    copy_tree(src, dst)
}

fn restore_backup(backup: &Path, dst: &Path) -> Result<(), String> {
    if dst.exists() {
        remove_any(dst)?;
    }
    copy_tree(backup, dst)?;
    remove_any(backup)
}

/// 目标目录下可用的「保留两者」名字：`报告.docx` → `报告 - 副本.docx` → `报告 - 副本 (2).docx`。
/// 同批次规划时也要避开已经被其它源占用的名字，否则并发 worker 会写同一个目标。
fn keep_both_name_reserved(dir: &Path, name: &str, reserved: &HashSet<PathBuf>) -> String {
    let (stem, ext) = split_name(name);
    let mut cand = format!("{stem} - 副本{ext}");
    let mut i = 2;
    while dir.join(&cand).exists() || reserved.contains(&dir.join(&cand)) {
        cand = format!("{stem} - 副本 ({i}){ext}");
        i += 1;
    }
    cand
}

fn split_name(name: &str) -> (String, String) {
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

/// 复制/移动前统计冲突项（UI 据此弹「已存在同名文件」对话框）。
pub fn conflicts(items: &[PathBuf], dest_dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    items
        .iter()
        .filter_map(|src| {
            let name = src.file_name()?.to_string_lossy().into_owned();
            let dst = dest_dir.join(&name);
            dst.exists().then_some((src.clone(), dst))
        })
        .collect()
}

/// 后台复制。`id` 由归约发号，用于把进度消息对应回 UI 的进度条。
pub fn start_copy_at(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy, id: u64) {
    run_op(items, dest_dir, policy, false, id)
}

/// 后台移动（跨卷时退化为复制 + 删除）。
pub fn start_move_at(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy, id: u64) {
    run_op(items, dest_dir, policy, true, id)
}

fn run_op(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy, move_src: bool, id: u64) {
    let pause = TransferControl::new_pause();
    let worker_pause = pause.clone();
    let token = spawnBlockingCancellable(
        move |token| {
            let control = TransferControl {
                cancel: token,
                pause: worker_pause,
            };
            do_transfer(&items, &dest_dir, &policy, move_src, id, &control)
        },
        move |result| {
            let op_id = match &result {
                Ok((id, ..)) => *id,
                Err(_) => id,
            };
            take_control(op_id);
            match result {
                Ok((op_id, ok, errors, records, cancelled)) => push(OpMsg::Finished {
                    id: op_id,
                    ok,
                    errors,
                    records,
                    cancelled,
                }),
                Err(e) => push(OpMsg::Finished {
                    id,
                    ok: 0,
                    errors: vec![e],
                    records: Vec::new(),
                    cancelled: false,
                }),
            }
        },
    );
    register_control(
        id,
        TransferControl {
            cancel: token.clone(),
            pause,
        },
    );
}

fn do_transfer(
    items: &[PathBuf],
    dest_dir: &Path,
    policy: &ConflictPolicy,
    move_src: bool,
    id: u64,
    control: &TransferControl,
) -> Result<(u64, usize, Vec<String>, Vec<TransferRecord>, bool), String> {
    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    // 1) 规划：目录树先建，文件摊平成队列；同时记下每个项目的真实落地路径。
    // 每个任务带上顶层项编号：目录只有子任务全部成功才算成功，避免部分失败还删源。
    let mut dirs: Vec<(PathBuf, PathBuf, usize)> = Vec::new();
    let mut files: Vec<(PathBuf, PathBuf, u64, usize)> = Vec::new();
    let mut records: Vec<TransferRecord> = Vec::new();
    let mut total_bytes = 0u64;
    let mut errors: Vec<String> = Vec::new();
    let mut reserved: HashSet<PathBuf> = HashSet::new();
    for src in items {
        let raw_name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".into());
        let name = resolve_name(dest_dir, &raw_name, policy, &reserved);
        let Some(name) = name else {
            continue; // Skip 策略：这一项没有落地，撤销时也不该动目标里的原件
        };
        let dst = dest_dir.join(&name);
        // 原地操作（同目录 + 覆盖）会让 dst == src：copy_file 先截断再读，等于把文件清空，
        // 移动还会顺手删源。这种项直接当无处理掉，和「不能把文件移动到自身」一致。
        if dst == *src {
            continue;
        }
        reserved.insert(dst.clone());
        // CustomName 指向已存在的文件时也是覆盖，必须先备份；指向空名字时只是重命名。
        let overwrite = matches!(policy, ConflictPolicy::Overwrite | ConflictPolicy::CustomName(_));
        let backup = if dst.exists() && overwrite {
            let path = backup_dir().join(format!("{}-{}-{}", now_ms(), id, records.len()));
            match backup_tree(&dst, &path) {
                Ok(()) => Some(path),
                Err(e) => {
                    // 备份不了就宁可不覆盖，并清掉半成品备份。
                    let _ = remove_any(&path);
                    errors.push(format!("无法备份 {}：{e}", dst.display()));
                    continue;
                }
            }
        } else {
            None
        };
        let owner = records.len();
        if src.is_dir() {
            plan_dir(src, &dst, &mut dirs, &mut files, &mut total_bytes, owner);
        } else {
            let len = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
            total_bytes += len;
            files.push((src.clone(), dst.clone(), len, owner));
        }
        records.push(TransferRecord {
            src: src.clone(),
            dst,
            backup,
            moved: move_src,
        });
    }
    let mut succeeded: HashSet<PathBuf> = HashSet::new();
    for (_, d, _) in &dirs {
        match fs::create_dir_all(d) {
            Ok(()) => {
                succeeded.insert(d.clone());
            }
            Err(e) => errors.push(format!("{}: {e}", d.display())),
        }
    }
    // 2) 并发搬运文件；先留一份目标→顶层项的映射，任务队列移进 Mutex 后仍能核对结果。
    let file_owner: Vec<(PathBuf, usize)> = files
        .iter()
        .map(|(_, dst, _, owner)| (dst.clone(), *owner))
        .collect();
    let queue = Mutex::new(files);
    let errs = Mutex::new(Vec::<String>::new());
    let done = Mutex::new(HashSet::<PathBuf>::new());
    let done_bytes = AtomicU64::new(0);
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().min(6))
        .unwrap_or(2)
        .max(2);
    std::thread::scope(|sc| {
        for _ in 0..workers {
            let q = &queue;
            let counter = &done_bytes;
            let errs = &errs;
            let done = &done;
            sc.spawn(move || {
                loop {
                    control.wait_if_paused();
                    if control.is_cancelled() {
                        break;
                    }
                    let task = { q.lock().unwrap().pop() };
                    let Some((src, dst, _len, _owner)) = task else { break };
                    let current = dst
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    // 每个 worker 自己节流；done 仍是全局累加值，reducer 会挡住乱序回退。
                    let mut since_report = 0u64;
                    let result = copy_file(
                        &src,
                        &dst,
                        |n| {
                            since_report += n;
                            let done_bytes = counter.fetch_add(n, Ordering::Relaxed) + n;
                            if since_report >= PROGRESS_STEP {
                                since_report = 0;
                                push(OpMsg::Progress {
                                    id,
                                    done_bytes,
                                    total_bytes,
                                    current: current.clone(),
                                });
                            }
                        },
                        || {
                            // 每个分块边界都响应暂停；恢复后若已中止则返回 true 退出。
                            control.wait_if_paused();
                            control.is_cancelled()
                        },
                    );
                    match result {
                        Ok(true) => {
                            done.lock().unwrap().insert(dst.clone());
                            // 收尾补一帧，保证进度条走到真实的完成量。
                            push(OpMsg::Progress {
                                id,
                                done_bytes: counter.load(Ordering::Relaxed),
                                total_bytes,
                                current: current.clone(),
                            });
                        }
                        // 取消掉的半成品不计入成功，后面的清理会删掉它并还原覆盖备份。
                        Ok(false) => {}
                        Err(e) => errs.lock().unwrap().push(format!("{}: {e}", src.display())),
                    }
                    if control.is_cancelled() {
                        break;
                    }
                }
            });
        }
    });
    errors.extend(errs.into_inner().unwrap());
    succeeded.extend(done.into_inner().unwrap());
    // 3) 目录顶层项只有子树全部落地才算成功；失败项清掉半成品并还原被覆盖的原件。
    let mut owner_ok = vec![true; records.len()];
    for (_, d, owner) in &dirs {
        if !succeeded.contains(d) {
            owner_ok[*owner] = false;
        }
    }
    for (dst, owner) in &file_owner {
        if !succeeded.contains(dst) {
            owner_ok[*owner] = false;
        }
    }
    let mut kept = Vec::new();
    for (i, r) in records.into_iter().enumerate() {
        if owner_ok.get(i).copied().unwrap_or(false) {
            kept.push(r);
            continue;
        }
        // 顶层文件取消在半路时 dst 已经创建并写了一段，必须一并删掉；
        // 目录同理，remove_any 会整棵清掉。覆盖场景随后由 backup 还原原件。
        let _ = remove_any(&r.dst);
        if let Some(backup) = &r.backup {
            if let Err(e) = restore_backup(backup, &r.dst) {
                errors.push(format!("无法还原 {} 的原内容：{e}", r.dst.display()));
            }
        }
    }
    records = kept;
    // 取消：已落地的文件保留，但源一律不动；令牌由登记处回收。
    let cancelled = control.is_cancelled();
    if cancelled {
        for r in &mut records {
            r.moved = false;
        }
    }
    // 4) 移动语义：只在内容确实落地后才删源，避免复制失败或取消把源一起丢掉。
    if move_src && !cancelled {
        for r in &mut records {
            if let Err(e) = remove_if_moved(&r.src, dest_dir) {
                errors.push(format!("{}: {e}", r.src.display()));
                r.moved = false;
            }
        }
    }
    let ok = records.len();
    Ok((id, ok, errors, records, cancelled))
}

fn resolve_name(
    dir: &Path,
    name: &str,
    policy: &ConflictPolicy,
    reserved: &HashSet<PathBuf>,
) -> Option<String> {
    if let ConflictPolicy::CustomName(custom) = policy {
        // 不允许借输入框跳目录：只取最后一段文件名。目标为空就是重命名，
        // 已存在则按覆盖处理（备份在规划阶段完成）；同批次撞名仍要避重。
        let base = std::path::Path::new(custom)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.to_string());
        return if reserved.contains(&dir.join(&base)) {
            Some(keep_both_name_reserved(dir, &base, reserved))
        } else {
            Some(base)
        };
    }

    let dst = dir.join(name);
    let disk_exists = dst.exists();
    let reserved_exists = reserved.contains(&dst);
    if !disk_exists && !reserved_exists {
        return Some(name.to_string());
    }
    match policy {
        ConflictPolicy::Skip => None,
        // 只有磁盘上真有同名项时覆盖；同一批次里撞名不能让两个 worker 写同一个文件。
        ConflictPolicy::Overwrite if disk_exists && !reserved_exists => Some(name.to_string()),
        _ => Some(keep_both_name_reserved(dir, name, reserved)),
    }
}

fn plan_dir(
    src: &Path,
    dst: &Path,
    dirs: &mut Vec<(PathBuf, PathBuf, usize)>,
    files: &mut Vec<(PathBuf, PathBuf, u64, usize)>,
    total: &mut u64,
    owner: usize,
) {
    dirs.push((src.to_path_buf(), dst.to_path_buf(), owner));
    let Ok(rd) = fs::read_dir(src) else { return };
    for de in rd.flatten() {
        let child_src = de.path();
        let child_dst = dst.join(de.file_name());
        if child_src.is_dir() {
            plan_dir(&child_src, &child_dst, dirs, files, total, owner);
        } else {
            let len = de.metadata().map(|m| m.len()).unwrap_or(0);
            *total += len;
            files.push((child_src, child_dst, len, owner));
        }
    }
}

/// 分块复制，每写入一块就回报一次字节数；是否节流由调用方的回调决定。
fn copy_file(
    src: &Path,
    dst: &Path,
    mut on_progress: impl FnMut(u64),
    should_stop: impl Fn() -> bool,
) -> Result<bool, String> {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let mut r = fs::File::open(src).map_err(|e| e.to_string())?;
    let mut w = fs::File::create(dst).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; COPY_BUF];
    loop {
        if should_stop() {
            return Ok(false);
        }
        let n = r.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        on_progress(n as u64);
    }
    Ok(true)
}

fn remove_if_moved(src: &Path, dest_dir: &Path) -> Result<(), String> {
    let name = match src.file_name() {
        Some(n) => n,
        None => return Ok(()),
    };
    let dst = dest_dir.join(name);
    if dst == src {
        return Ok(());
    }
    if src.is_dir() {
        fs::remove_dir_all(src).map_err(|e| e.to_string())
    } else {
        fs::remove_file(src).map_err(|e| e.to_string())
    }
}

/// 重命名（UI 线程直接调用：单次系统调用足够快）。
pub fn rename(from: &Path, to_name: &str) -> Result<PathBuf, String> {
    let to = from.with_file_name(to_name);
    fs::rename(from, &to).map_err(|e| e.to_string())?;
    Ok(to)
}

pub fn create_folder(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let p = dir.join(unique_name(dir, name));
    fs::create_dir(&p).map_err(|e| e.to_string())?;
    Ok(p)
}

pub fn create_file(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let p = dir.join(unique_name(dir, name));
    fs::write(&p, b"").map_err(|e| e.to_string())?;
    Ok(p)
}

/// 目录里没被占用的名字：`新建文件夹` → `新建文件夹 (2)` → …（后缀跟着走，同资源管理器）。
fn unique_name(dir: &Path, name: &str) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !name.starts_with('.') => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    let mut cand = name.to_string();
    for i in 2..=999 {
        if !dir.join(&cand).exists() {
            return cand;
        }
        cand = format!("{stem} ({i}){ext}");
    }
    cand
}

fn unique_path(p: &Path) -> PathBuf {
    let parent = p.parent().unwrap_or_else(|| Path::new("."));
    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".to_string());
    parent.join(unique_name(parent, &name))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ══════════════════ 回收站（按各系统原生约定，同卷移动） ══════════════════

/// 回收站里的一项：`id` 是回收目录内的实际文件名，`root` 记下所在卷的回收目录，
/// `meta` 是系统识别用的附带文件（Linux 的 .trashinfo / Windows 的 $I）。
#[derive(Clone, Debug)]
pub struct TrashRecord {
    pub id: String,
    pub name: String,
    pub origin: PathBuf,
    pub deleted_ms: i64,
    pub root: PathBuf,
    pub meta: Option<PathBuf>,
}

impl TrashRecord {
    /// 回收项在磁盘上的真实路径；虚拟页、还原和永久删除都走这里。
    pub fn path(&self) -> PathBuf {
        self.root.join(&self.id)
    }
}

/// 一个卷上的回收目录：放实际条目的目录，以及 Linux 放 .trashinfo 的兄弟目录。
#[derive(Clone, Debug)]
struct TrashLocation {
    root: PathBuf,
    #[cfg(target_os = "linux")]
    info_dir: PathBuf,
}

/// 应用数据目录：各平台按系统约定放置，配置和回收站索引都挂在它下面。
pub fn app_data_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME").map(|h| {
        PathBuf::from(h)
            .join("Library")
            .join("Application Support")
    });
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    #[cfg(not(any(windows, unix)))]
    let base = None;
    base.unwrap_or_else(|| PathBuf::from(".")).join("filemgr")
}

/// 索引放在应用数据下；真正的回收项按各系统约定放在源路径同卷的位置。
pub fn user_data_dir() -> PathBuf {
    app_data_dir().join("Trash")
}

/// 压缩包解包的暂存目录：把包内选中的条目解到这里，再当作普通复制源粘贴出去。
///
/// 每次暂存前会整体清空，所以同一时刻只有一批暂存内容；粘贴完成后残留会留到
/// 下一次暂存为止，不影响撤销（撤销只删目标副本，不动这里的源）。
pub fn staging_dir() -> PathBuf {
    app_data_dir().join("Staging")
}

/// 兼容旧索引的默认根目录；新记录以 `TrashRecord::root` 为准。
pub fn trash_dir() -> PathBuf {
    user_data_dir()
}

#[cfg(test)]
static TEST_INDEX_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(test)]
fn set_test_index_dir(dir: PathBuf) {
    *TEST_INDEX_DIR.lock().unwrap() = Some(dir);
}

#[cfg(test)]
fn clear_test_index_dir() {
    *TEST_INDEX_DIR.lock().unwrap() = None;
}

fn index_dir() -> PathBuf {
    #[cfg(test)]
    {
        if let Some(dir) = TEST_INDEX_DIR.lock().unwrap().clone() {
            return dir;
        }
    }
    trash_dir()
}

fn index_path() -> PathBuf {
    index_dir().join("index.tsv")
}

fn index_backup_path() -> PathBuf {
    index_dir().join("index.tsv.bak")
}

fn index_temp_path() -> PathBuf {
    index_dir().join(format!("index.tsv.{}.tmp", std::process::id()))
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unesc(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn trash_records() -> Vec<TrashRecord> {
    // 原子替换时主文件可能短暂缺失；退回备份，避免升级/崩溃后条目全部消失。
    let text = fs::read_to_string(index_path())
        .or_else(|_| fs::read_to_string(index_backup_path()))
        .unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 {
                return None;
            }
            // 旧索引没有后两列，按原来的应用数据目录定位，避免升级后条目消失。
            let root = cols
                .get(4)
                .filter(|s| !s.is_empty())
                .map(|s| PathBuf::from(unesc(s)))
                .unwrap_or_else(trash_dir);
            let meta = cols
                .get(5)
                .filter(|s| !s.is_empty())
                .map(|s| PathBuf::from(unesc(s)));
            Some(TrashRecord {
                id: cols[0].to_string(),
                name: unesc(cols[1]),
                origin: PathBuf::from(unesc(cols[2])),
                deleted_ms: cols[3].parse().unwrap_or(0),
                root,
                meta,
            })
        })
        .collect()
}

fn write_trash_records(records: &[TrashRecord]) -> Result<(), String> {
    fs::create_dir_all(index_dir()).map_err(|e| e.to_string())?;
    let mut text = String::new();
    for r in records {
        let meta = r
            .meta
            .as_ref()
            .map(|p| esc(&p.to_string_lossy()))
            .unwrap_or_default();
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            r.id,
            esc(&r.name),
            esc(&r.origin.to_string_lossy()),
            r.deleted_ms,
            esc(&r.root.to_string_lossy()),
            meta
        ));
    }
    let path = index_path();
    let tmp = index_temp_path();
    let bak = index_backup_path();
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    if path.exists() {
        let _ = fs::remove_file(&bak);
        if let Err(e) = fs::rename(&path, &bak) {
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    }
    if let Err(e) = fs::rename(&tmp, &path) {
        // 替换失败就把旧索引搬回去，宁可保留旧状态也不能让回收站变空。
        if bak.exists() {
            let _ = fs::rename(&bak, &path);
        }
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    let _ = fs::remove_file(&bak);
    Ok(())
}

/// 路径所在卷的根：Unix 按 st_dev 向上找挂载点，Windows 按盘符 / UNC 前缀。
#[cfg(unix)]
fn volume_root_of(path: &Path) -> PathBuf {
    let Some(dev) = fs::symlink_metadata(path)
        .or_else(|_| fs::metadata(path))
        .ok()
        .map(|m| m.dev())
    else {
        return PathBuf::from(std::path::MAIN_SEPARATOR_STR);
    };
    let mut root = path.to_path_buf();
    while let Some(parent) = root.parent() {
        if parent == root {
            break;
        }
        if fs::metadata(parent).map(|m| m.dev()).ok() != Some(dev) {
            break;
        }
        root = parent.to_path_buf();
    }
    root
}

#[cfg(windows)]
fn windows_volume_prefix(path: &Path) -> Option<PathBuf> {
    path.components().find_map(|c| match c {
        std::path::Component::Prefix(p) => Some(PathBuf::from(p.as_os_str())),
        _ => None,
    })
}

#[cfg(windows)]
fn volume_root_of(path: &Path) -> PathBuf {
    let mut best: Option<PathBuf> = None;
    for v in super::places::volumes() {
        if path_starts_with(path, &v.root)
            && best
                .as_ref()
                .is_none_or(|b| v.root.components().count() > b.components().count())
        {
            best = Some(v.root);
        }
    }
    best.or_else(|| windows_volume_prefix(path))
        .unwrap_or_else(|| PathBuf::from(std::path::MAIN_SEPARATOR_STR))
}

#[cfg(windows)]
fn path_starts_with(path: &Path, root: &Path) -> bool {
    let p = super::places::norm_key(path);
    let r = super::places::norm_key(root);
    if p == r {
        return true;
    }
    let r = r.trim_end_matches(std::path::MAIN_SEPARATOR_STR);
    r.is_empty() || p.starts_with(&format!("{r}{}", std::path::MAIN_SEPARATOR_STR))
}

/// 删除入回收站只允许同卷 rename；跨卷一律报错，绝不静默复制。
fn same_volume(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    if let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        return ma.dev() == mb.dev();
    }
    #[cfg(windows)]
    if let (Some(pa), Some(pb)) = (windows_volume_prefix(a), windows_volume_prefix(b)) {
        return super::places::norm_key(&pa) == super::places::norm_key(&pb);
    }
    super::places::norm_key(a) == super::places::norm_key(b)
}

fn move_same_volume(src: &Path, dst: &Path) -> Result<(), String> {
    ensure_parent(dst)?;
    // dst 还不存在，必须拿已创建的父目录判断卷。
    let dst_parent = dst.parent().unwrap_or(dst);
    if !same_volume(src, dst_parent) {
        return Err(format!(
            "“{}” 与目标不在同一卷，不能移入回收站",
            src.display()
        ));
    }
    fs::rename(src, dst).map_err(|e| e.to_string())
}

fn push_unique(paths: &mut Vec<PathBuf>, p: PathBuf) {
    if !paths
        .iter()
        .any(|x| super::places::same_path(x, &p))
    {
        paths.push(p);
    }
}

/// Linux：XDG trash spec 的每卷 `.Trash/<uid>`（需 sticky）或 `.Trash-<uid>`。
#[cfg(target_os = "linux")]
fn trash_location_for(origin: &Path) -> Result<TrashLocation, String> {
    let volume = volume_root_of(origin);
    let marker = volume.join(".Trash");
    let uid = unsafe { libc::getuid() };
    let sticky = marker.is_dir()
        && fs::metadata(&marker)
            .map(|m| m.permissions().mode() & 0o1000 != 0)
            .unwrap_or(false);

    // 首选挂载点的 XDG 目录；卷根不可写时沿源路径往上找同卷可写目录，绝不回退到别的卷。
    let mut bases = Vec::new();
    if sticky {
        push_unique(&mut bases, marker.join(uid.to_string()));
    } else {
        push_unique(&mut bases, volume.join(format!(".Trash-{uid}")));
    }
    let mut cur = origin.parent().unwrap_or(origin);
    loop {
        push_unique(&mut bases, cur.join(format!(".Trash-{uid}")));
        if super::places::same_path(cur, &volume) {
            break;
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => break,
        }
    }

    for base in bases {
        let root = base.join("files");
        let info = base.join("info");
        if fs::create_dir_all(&root).is_err() || fs::create_dir_all(&info).is_err() {
            let _ = fs::remove_dir(&info);
            let _ = fs::remove_dir(&root);
            let _ = fs::remove_dir(&base);
            continue;
        }
        if check_trash_volume(origin, &root).is_err() {
            let _ = fs::remove_dir(&info);
            let _ = fs::remove_dir(&root);
            let _ = fs::remove_dir(&base);
            continue;
        }
        if !sticky || !super::places::same_path(base.parent().unwrap_or(&base), &marker) {
            let _ = fs::set_permissions(&base, fs::Permissions::from_mode(0o700));
        }
        return Ok(TrashLocation {
            root,
            info_dir: info,
        });
    }
    Err(format!(
        "找不到与 {} 同卷且可写的回收站目录",
        origin.display()
    ))
}

/// macOS：主卷用 `~/.Trash`，其它卷用 `/Volumes/<卷>/.Trashes/<uid>`。
#[cfg(target_os = "macos")]
fn trash_location_for(origin: &Path) -> Result<TrashLocation, String> {
    let volume = volume_root_of(origin);
    let uid = unsafe { libc::getuid() };
    let home = super::places::known_folder_path(super::places::KnownFolder::Profile)
        .ok_or_else(|| "找不到个人目录，无法确定废纸篓位置".to_string())?;
    let root = if same_volume(origin, &home) {
        // APFS 数据卷可能以 /System/Volumes/Data/... 呈现，按是否同 home 卷判断更可靠。
        home.join(".Trash")
    } else {
        let base = volume.join(".Trashes");
        fs::create_dir_all(&base).map_err(|e| e.to_string())?;
        let _ = fs::set_permissions(&base, fs::Permissions::from_mode(0o1777));
        let user_root = base.join(uid.to_string());
        fs::create_dir_all(&user_root).map_err(|e| e.to_string())?;
        let _ = fs::set_permissions(&user_root, fs::Permissions::from_mode(0o700));
        user_root
    };
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    check_trash_volume(origin, &root)?;
    Ok(TrashLocation { root })
}

/// Windows：每卷 `$Recycle.Bin/<SID>`，条目写成系统识别的 `$R` + `$I` 配对。
#[cfg(windows)]
fn trash_location_for(origin: &Path) -> Result<TrashLocation, String> {
    let sid = windows_user_sid()?;
    let root = volume_root_of(origin).join("$Recycle.Bin").join(sid);
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    check_trash_volume(origin, &root)?;
    Ok(TrashLocation { root })
}

#[cfg(not(any(windows, unix)))]
fn trash_location_for(origin: &Path) -> Result<TrashLocation, String> {
    let root = volume_root_of(origin).join("Trash");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    check_trash_volume(origin, &root)?;
    Ok(TrashLocation { root })
}

fn check_trash_volume(origin: &Path, root: &Path) -> Result<(), String> {
    if same_volume(origin, root) {
        Ok(())
    } else {
        Err(format!(
            "回收目录 {} 与源 {} 不在同一卷",
            root.display(),
            origin.display()
        ))
    }
}

/// Windows 上 `$I` 文件名与 `$R` 只差前缀。
#[cfg(windows)]
fn trash_info_name(id: &str) -> String {
    format!("$I{}", id.strip_prefix("$R").unwrap_or(id))
}

#[cfg(windows)]
static WINDOWS_SID: OnceLock<Option<String>> = OnceLock::new();

#[cfg(windows)]
fn windows_user_sid() -> Result<&'static str, String> {
    let sid = WINDOWS_SID.get_or_init(|| read_windows_sid().ok());
    sid.as_deref()
        .ok_or_else(|| "无法取得当前用户的 SID，不能定位系统回收站".to_string())
}

#[cfg(windows)]
fn wide_from_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let mut len = 0usize;
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}

#[cfg(windows)]
fn read_windows_sid() -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err("OpenProcessToken 失败".into());
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        if len == 0 {
            CloseHandle(token);
            return Err("GetTokenInformation 取长度失败".into());
        }
        // TOKEN_USER 内含指针；用 u64 缓冲保证对齐。
        let mut buf = vec![0u64; (len as usize + 7) / 8];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            len,
            &mut len,
        );
        if ok == 0 {
            CloseHandle(token);
            return Err("GetTokenInformation 失败".into());
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut raw: windows_sys::core::PWSTR = std::ptr::null_mut();
        let converted = ConvertSidToStringSidW(user.User.Sid, &mut raw);
        let sid = if converted == 0 {
            String::new()
        } else {
            wide_from_ptr(raw)
        };
        if converted != 0 {
            LocalFree(raw.cast());
        }
        CloseHandle(token);
        if sid.is_empty() {
            Err("ConvertSidToStringSidW 失败".into())
        } else {
            Ok(sid)
        }
    }
}

/// Linux 的 .trashinfo 要求 DeletionDate 为 UTC 的 `YYYY-MM-DDTHH:MM:SS`。
#[cfg(target_os = "linux")]
fn utc_datetime(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

#[cfg(target_os = "linux")]
fn trash_url_path(path: &Path) -> String {
    let mut out = String::new();
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn write_trash_metadata(
    loc: &TrashLocation,
    id: &str,
    origin: &Path,
    deleted_ms: i64,
) -> Result<Option<PathBuf>, String> {
    let meta = loc.info_dir.join(format!("{id}.trashinfo"));
    let body = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        trash_url_path(origin),
        utc_datetime(deleted_ms)
    );
    fs::write(&meta, body).map_err(|e| e.to_string())?;
    Ok(Some(meta))
}

#[cfg(windows)]
fn write_trash_metadata(
    _loc: &TrashLocation,
    id: &str,
    origin: &Path,
    deleted_ms: i64,
) -> Result<Option<PathBuf>, String> {
    let meta = _loc.root.join(trash_info_name(id));
    let size = fs::symlink_metadata(origin)
        .map(|m| if m.is_file() { m.len() } else { 0 })
        .unwrap_or(0);
    // FILETIME：自 1601-01-01 起，单位 100ns。
    let filetime = 116_444_736_000_000_000i64 + deleted_ms.saturating_mul(10_000);
    let units: Vec<u16> = origin
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut bytes = Vec::with_capacity(28 + units.len() * 2);
    bytes.extend_from_slice(&2u64.to_le_bytes());
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.extend_from_slice(&filetime.to_le_bytes());
    bytes.extend_from_slice(&(units.len() as u32).to_le_bytes());
    for u in units {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(&meta, bytes).map_err(|e| e.to_string())?;
    Ok(Some(meta))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn write_trash_metadata(
    _loc: &TrashLocation,
    _id: &str,
    _origin: &Path,
    _deleted_ms: i64,
) -> Result<Option<PathBuf>, String> {
    Ok(None)
}

#[cfg(windows)]
fn trash_item_name(origin: &Path, loc: &TrashLocation, stamp: i64, seq: u64, i: usize) -> String {
    let ext = origin
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let suffix = format!("{:08X}{:04X}{:02X}", stamp as u32, seq as u16, i as u8);
    unique_name(&loc.root, &format!("$R{suffix}{ext}"))
}

#[cfg(not(windows))]
fn trash_item_name(origin: &Path, loc: &TrashLocation, _stamp: i64, _seq: u64, _i: usize) -> String {
    let name = origin
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".to_string());
    unique_name(&loc.root, &name)
}

fn remove_record_files(r: &TrashRecord) -> Result<(), String> {
    // 先删元数据：元数据删不掉时实际条目还在，索引保留它仍可还原/重试。
    if let Some(meta) = &r.meta {
        if meta.exists() {
            fs::remove_file(meta).map_err(|e| e.to_string())?;
        }
    }
    let p = r.path();
    if p.is_dir() {
        fs::remove_dir_all(p).map_err(|e| e.to_string())?;
    } else if p.exists() {
        fs::remove_file(p).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn record_matches_path(r: &TrashRecord, p: &Path) -> bool {
    if super::places::same_path(&r.path(), p) {
        return true;
    }
    // 裸 id 只在路径确实位于这条记录的回收目录里时才认；
    // 否则普通视图里同名文件的 Shift+Delete 会误注销回收站索引。
    p.parent().is_some_and(|parent| super::places::same_path(parent, &r.root))
        && p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == r.id)
}

fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // 还原/撤销时目标卷可能变化；这里才允许回退到复制+删除。
    if src.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for e in fs::read_dir(src).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            move_path(&e.path(), &dst.join(e.file_name()))?;
        }
        fs::remove_dir_all(src).map_err(|e| e.to_string())?;
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(src, dst).map_err(|e| e.to_string())?;
        fs::remove_file(src).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    }
}

/// 应用内回收站始终可用，普通删除不需要「不可撤销」确认。
pub fn has_recycle_bin() -> bool {
    true
}

static TRASH_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn delete_to_recycle_bin(paths: &[PathBuf]) -> Result<usize, String> {
    let mut records = trash_records();
    let stamp = now_ms();
    let seq = TRASH_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut n = 0usize;
    let mut failure = None;
    for (i, p) in paths.iter().enumerate() {
        let origin = absolute(p);
        let name = origin
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| origin.to_string_lossy().into_owned());
        let loc = match trash_location_for(&origin) {
            Ok(loc) => loc,
            Err(e) => {
                failure = Some(e);
                break;
            }
        };
        let id = trash_item_name(&origin, &loc, stamp, seq, i);
        let dst = loc.root.join(&id);
        if let Err(e) = move_same_volume(&origin, &dst) {
            failure = Some(e);
            break;
        }
        let meta = match write_trash_metadata(&loc, &id, &origin, stamp) {
            Ok(meta) => meta,
            Err(e) => {
                // 元数据写失败就把条目放回原处，别留下系统不认识的孤儿项。
                let _ = move_path(&dst, &origin);
                failure = Some(e);
                break;
            }
        };
        records.push(TrashRecord {
            id,
            name,
            origin,
            deleted_ms: stamp,
            root: loc.root,
            meta,
        });
        n += 1;
    }
    // 即使中途出错也要落盘已经搬走的项，避免索引和磁盘脱节。
    // 索引本身写失败时先尝试把本次搬走的项回滚；回滚不了的再尽力写回索引，保证可恢复。
    if let Err(e) = write_trash_records(&records) {
        let mut stuck = Vec::new();
        for r in records.iter().skip(records.len().saturating_sub(n)) {
            if move_path(&r.path(), &r.origin).is_ok() {
                if let Some(meta) = &r.meta {
                    let _ = fs::remove_file(meta);
                }
            } else {
                stuck.push(r.clone());
            }
        }
        if stuck.is_empty() {
            return Err(format!("回收站索引写入失败，已回滚 {n} 项：{e}"));
        }
        let mut base = trash_records();
        base.extend(stuck.clone());
        let _ = write_trash_records(&base);
        return Err(format!(
            "回收站索引写入失败，{} 项无法回滚，已尝试写回索引：{e}",
            stuck.len()
        ));
    }
    match failure {
        Some(e) => Err(format!("已移入回收站 {n} 项，其余项失败：{e}")),
        None => Ok(n),
    }
}

pub fn restore_from_trash(paths: &[PathBuf]) -> Result<usize, String> {
    let mut records = trash_records();
    let mut done_pos = Vec::new();
    let mut failure = None;
    for p in paths {
        let Some(pos) = records.iter().position(|r| record_matches_path(r, p)) else {
            continue;
        };
        let rec = records[pos].clone();
        let mut dest = rec.origin.clone();
        if dest.exists() {
            dest = unique_path(&dest);
        }
        if let Err(e) = move_path(&rec.path(), &dest) {
            failure = Some(e);
            break;
        }
        if let Some(meta) = &rec.meta {
            let _ = fs::remove_file(meta);
        }
        done_pos.push(pos);
    }
    // 先落盘已成功还原的部分，失败项仍留在索引里，重启后还能重试。
    done_pos.sort_unstable();
    done_pos.dedup();
    let n = done_pos.len();
    for pos in done_pos.into_iter().rev() {
        records.remove(pos);
    }
    write_trash_records(&records)?;
    match failure {
        Some(e) => Err(format!("已还原 {n} 项，其余项失败：{e}")),
        None => Ok(n),
    }
}

pub fn empty_trash() -> Result<usize, String> {
    let records = trash_records();
    let mut done_pos = Vec::new();
    let mut failure = None;
    for (i, r) in records.iter().enumerate() {
        match remove_record_files(r) {
            Ok(()) => done_pos.push(i),
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    let n = done_pos.len();
    let mut roots = Vec::new();
    let mut infos = Vec::new();
    for pos in &done_pos {
        let r = &records[*pos];
        push_unique(&mut roots, r.root.clone());
        if let Some(meta) = &r.meta {
            if let Some(dir) = meta.parent() {
                push_unique(&mut infos, dir.to_path_buf());
            }
        }
    }
    for info in infos {
        let _ = fs::remove_dir(info);
    }
    for root in roots {
        let _ = fs::remove_dir(root);
    }
    // 删除失败的项留在索引里，用户仍能看到并重试/还原。
    let mut remaining = records;
    for pos in done_pos.into_iter().rev() {
        remaining.remove(pos);
    }
    write_trash_records(&remaining)?;
    match failure {
        Some(e) => Err(format!("已清空 {n} 项，其余项失败：{e}")),
        None => Ok(n),
    }
}

/// 永久删除（Shift+Delete）。
pub fn delete_forever(paths: &[PathBuf]) -> Result<usize, String> {
    // 在回收站视图里永久删除时，索引和系统元数据都要同步移除。
    let mut records = trash_records();
    let matches: Vec<Option<usize>> = paths
        .iter()
        .map(|p| records.iter().position(|r| record_matches_path(r, p)))
        .collect();
    let mut done_pos = Vec::new();
    let mut failure = None;
    let mut n = 0usize;
    for (p, pos) in paths.iter().zip(matches) {
        let result = if p.is_dir() {
            fs::remove_dir_all(p)
        } else {
            fs::remove_file(p)
        };
        match result {
            Ok(()) => {
                if let Some(pos) = pos {
                    done_pos.push(pos);
                    if let Some(meta) = &records[pos].meta {
                        let _ = fs::remove_file(meta);
                    }
                }
                n += 1;
            }
            Err(e) => {
                failure = Some(e.to_string());
                break;
            }
        }
    }
    // 失败时只从索引移除已经真正删掉的项，避免留下看不见也清不掉的垃圾。
    done_pos.sort_unstable();
    done_pos.dedup();
    for pos in done_pos.into_iter().rev() {
        records.remove(pos);
    }
    write_trash_records(&records)?;
    match failure {
        Some(e) => Err(format!("已删除 {n} 项，其余项失败：{e}")),
        None => Ok(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::UI_TEST_LOCK;
    use std::sync::atomic::AtomicU64;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn test_control() -> TransferControl {
        TransferControl {
            cancel: CancelToken::new(),
            pause: TransferControl::new_pause(),
        }
    }

    struct TestIndexGuard;

    impl Drop for TestIndexGuard {
        fn drop(&mut self) {
            clear_test_index_dir();
        }
    }

    fn set_index(root: &Path) -> TestIndexGuard {
        let index = root.join("index");
        fs::create_dir_all(&index).unwrap();
        set_test_index_dir(index);
        TestIndexGuard
    }

    fn cleanup_trash_dirs(records: &[TrashRecord]) {
        for r in records {
            if let Some(meta) = &r.meta {
                let _ = fs::remove_file(meta);
                if let Some(dir) = meta.parent() {
                    let _ = fs::remove_dir(dir);
                }
            }
            let _ = fs::remove_dir(&r.root);
            if let Some(parent) = r.root.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }

    fn temp_dir() -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let p = std::env::temp_dir().join(format!(
            "filemgr-ops-{}-{}-{}",
            std::process::id(),
            nanos,
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn copy_file_reports_progress_per_chunk() {
        let root = temp_dir();
        let src = root.join("src.bin");
        let dst = root.join("dst.bin");
        let payload = vec![0x5A; COPY_BUF * 2 + 123];
        fs::write(&src, &payload).unwrap();
        let mut reported = 0u64;
        let mut calls = 0usize;
        copy_file(&src, &dst, |n| {
            reported += n;
            calls += 1;
        }, || false)
        .unwrap();
        assert_eq!(fs::read(&dst).unwrap(), payload);
        assert_eq!(reported, payload.len() as u64);
        assert!(calls >= 3, "分块复制应多次回调，实际 {calls} 次");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn undo_uses_final_name_and_ignores_skipped_items() {
        let root = temp_dir();
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let src = src_dir.join("a.txt");
        fs::write(&src, b"new").unwrap();
        let original = dst_dir.join("a.txt");
        fs::write(&original, b"old").unwrap();

        let (_, ok, errors, records, _) = do_transfer(
            &[src.clone()],
            &dst_dir,
            &ConflictPolicy::KeepBoth,
            false,
            101,
            &test_control(),
        )
        .unwrap();
        assert!(errors.is_empty());
        assert_eq!(ok, 1);
        let copied = dst_dir.join("a - 副本.txt");
        assert_eq!(records[0].dst, copied);
        assert_eq!(fs::read(&original).unwrap(), b"old");
        assert_eq!(fs::read(&copied).unwrap(), b"new");

        let step = UndoStep::from_records(&records).unwrap();
        step.apply(false).unwrap();
        assert!(!copied.exists());
        assert!(src.exists());
        assert_eq!(fs::read(&original).unwrap(), b"old");
        step.apply(true).unwrap();
        assert_eq!(fs::read(&copied).unwrap(), b"new");

        let (_, _, _, skipped, _) = do_transfer(
            &[src],
            &dst_dir,
            &ConflictPolicy::Skip,
            false,
            102,
            &test_control(),
        )
        .unwrap();
        assert!(skipped.is_empty());
        assert!(UndoStep::from_records(&skipped).is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn batch_keeps_distinct_targets_for_same_name() {
        let root = temp_dir();
        let src_a = root.join("a/src/a.txt");
        let src_b = root.join("b/src/a.txt");
        let dst_dir = root.join("dst");
        for (p, text) in [(&src_a, "one"), (&src_b, "two")] {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }

        let (_, ok, errors, records, _) = do_transfer(
            &[src_a.clone(), src_b.clone()],
            &dst_dir,
            &ConflictPolicy::KeepBoth,
            false,
            992,
            &test_control(),
        )
        .unwrap();
        assert!(errors.is_empty());
        assert_eq!(ok, 2);
        assert_eq!(records.len(), 2);
        assert_ne!(records[0].dst, records[1].dst);
        assert_eq!(fs::read(dst_dir.join("a.txt")).unwrap(), b"one");
        assert_eq!(fs::read(dst_dir.join("a - 副本.txt")).unwrap(), b"two");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_name_uses_typed_name_when_target_is_free() {
        let root = temp_dir();
        let src = root.join("src/a.txt");
        let dst_dir = root.join("dst");
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        fs::write(&src, b"new").unwrap();
        let original_conflict = dst_dir.join("a.txt");
        fs::write(&original_conflict, b"old").unwrap();

        let (_, ok, errors, records, _) = do_transfer(
            &[src.clone()],
            &dst_dir,
            &ConflictPolicy::CustomName("renamed.txt".into()),
            false,
            993,
            &test_control(),
        )
        .unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(ok, 1);
        assert_eq!(fs::read(dst_dir.join("renamed.txt")).unwrap(), b"new");
        assert_eq!(fs::read(&original_conflict).unwrap(), b"old");
        assert!(!dst_dir.join("renamed - 副本.txt").exists());
        assert!(records[0].backup.is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_name_overwrites_existing_typed_target_with_backup() {
        let root = temp_dir();
        let src = root.join("src/a.txt");
        let dst_dir = root.join("dst");
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        fs::write(&src, b"new").unwrap();
        let target = dst_dir.join("renamed.txt");
        fs::write(&target, b"old").unwrap();

        let (_, _, _, records, _) = do_transfer(
            &[src.clone()],
            &dst_dir,
            &ConflictPolicy::CustomName("renamed.txt".into()),
            false,
            994,
            &test_control(),
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        let backup = records[0].backup.clone().expect("覆盖同名新名字应先备份");
        let step = UndoStep::from_records(&records).unwrap();
        step.apply(false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"old");
        let _ = fs::remove_file(&backup);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn overwrite_undo_restores_previous_content() {
        let root = temp_dir();
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let src = src_dir.join("a.txt");
        fs::write(&src, b"new").unwrap();
        let target = dst_dir.join("a.txt");
        fs::write(&target, b"old").unwrap();

        let (_, _, _, records, _) = do_transfer(
            &[src],
            &dst_dir,
            &ConflictPolicy::Overwrite,
            false,
            103,
            &test_control(),
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        let backup = records[0].backup.clone().unwrap();
        let step = UndoStep::from_records(&records).unwrap();
        step.apply(false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(!backup.exists());
        step.apply(true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        let _ = fs::remove_file(&backup);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn moved_overwrite_undo_restores_both_sides() {
        let root = temp_dir();
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let src = src_dir.join("a.txt");
        fs::write(&src, b"moved").unwrap();
        let target = dst_dir.join("a.txt");
        fs::write(&target, b"old").unwrap();

        let (_, _, _, records, _) = do_transfer(
            &[src.clone()],
            &dst_dir,
            &ConflictPolicy::Overwrite,
            true,
            104,
            &test_control(),
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"moved");
        assert!(!src.exists());
        let backup = records[0].backup.clone().unwrap();
        let step = UndoStep::from_records(&records).unwrap();
        step.apply(false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(fs::read(&src).unwrap(), b"moved");
        step.apply(true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"moved");
        assert!(!src.exists());
        let _ = fs::remove_file(&backup);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn partial_directory_move_keeps_source_tree() {
        let root = temp_dir();
        let src = root.join("src");
        fs::create_dir_all(src.join("blocked")).unwrap();
        fs::write(src.join("blocked/file.txt"), b"payload").unwrap();

        let dest = root.join("dest");
        fs::create_dir_all(dest.join("src")).unwrap();
        fs::write(dest.join("src/blocked"), b"obstacle").unwrap();

        let (_, ok, _, records, _) = do_transfer(
            &[src.clone()],
            &dest,
            &ConflictPolicy::Overwrite,
            true,
            991,
            &test_control(),
        )
        .unwrap();
        assert_eq!(ok, 0);
        assert!(records.is_empty());
        assert_eq!(fs::read(src.join("blocked/file.txt")).unwrap(), b"payload");
        assert!(dest.join("src/blocked").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancelled_file_copy_removes_partial_destination() {
        let root = temp_dir();
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let src = src_dir.join("big.bin");
        let dst = dst_dir.join("big.bin");
        fs::write(&src, vec![0x5A; COPY_BUF * 32]).unwrap();

        let control = test_control();
        let watcher_token = control.cancel.clone();
        let watcher_dst = dst.clone();
        let watcher = std::thread::spawn(move || {
            // 等目标确实写出一段再取消，保证覆盖的是“半成品文件”场景。
            for _ in 0..5000 {
                if fs::metadata(&watcher_dst)
                    .map(|m| m.len() > (COPY_BUF * 2) as u64)
                    .unwrap_or(false)
                {
                    watcher_token.cancel();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });

        let (_, ok, _, records, cancelled) = do_transfer(
            &[src.clone()],
            &dst_dir,
            &ConflictPolicy::KeepBoth,
            false,
            777,
            &control,
        )
        .unwrap();
        watcher.join().unwrap();

        assert!(cancelled, "测试应在复制半途取消");
        assert_eq!(ok, 0);
        assert!(records.is_empty());
        assert!(src.exists(), "取消复制不能删源");
        assert!(!dst.exists(), "取消后必须删掉未复制完的目标文件");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pause_resume_keeps_partial_file_and_finishes() {
        let root = temp_dir();
        let src_dir = root.join("src");
        let dst_dir = root.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();
        let src = src_dir.join("big.bin");
        let dst = dst_dir.join("big.bin");
        let payload = vec![0x5A; COPY_BUF * 32];
        fs::write(&src, &payload).unwrap();

        let control = test_control();
        let worker_control = control.clone();
        let worker_src = src.clone();
        let worker_dst_dir = dst_dir.clone();
        let worker = std::thread::spawn(move || {
            do_transfer(
                &[worker_src],
                &worker_dst_dir,
                &ConflictPolicy::KeepBoth,
                false,
                778,
                &worker_control,
            )
        });

        let mut watched = false;
        for _ in 0..5000 {
            if fs::metadata(&dst)
                .map(|m| m.len() > (COPY_BUF * 2) as u64)
                .unwrap_or(false)
            {
                control.pause();
                watched = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(watched, "应观察到写入中的半成品文件");
        std::thread::sleep(std::time::Duration::from_millis(50));
        let paused_len = fs::metadata(&dst).unwrap().len();
        assert!(control.is_paused());
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(fs::metadata(&dst).unwrap().len(), paused_len, "暂停期间不应继续写入");

        control.resume();
        let (_, ok, errors, _, cancelled) = worker.join().unwrap().unwrap();
        assert!(errors.is_empty());
        assert!(!cancelled);
        assert_eq!(ok, 1);
        assert_eq!(fs::read(&dst).unwrap(), payload);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn delete_to_bin_uses_native_same_volume_root_and_restores() {
        let _ui = UI_TEST_LOCK.lock().unwrap();
        let root = temp_dir();
        let _index = set_index(&root);
        let src_dir = root.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let src = src_dir.join("a.txt");
        fs::write(&src, b"hello").unwrap();

        assert_eq!(delete_to_recycle_bin(&[src.clone()]).unwrap(), 1);
        assert!(!src.exists());
        let records = trash_records();
        assert_eq!(records.len(), 1);
        let rec = &records[0];
        let stored = rec.path();
        assert!(stored.exists());
        assert_eq!(fs::read(&stored).unwrap(), b"hello");
        assert!(same_volume(&src_dir, &stored), "回收项必须与源同卷");
        assert_ne!(rec.root, trash_dir(), "不能再用应用数据目录当回收站");
        #[cfg(target_os = "linux")]
        {
            let meta = rec.meta.as_ref().expect("Linux 需要 .trashinfo");
            let text = fs::read_to_string(meta).unwrap();
            assert!(text.starts_with("[Trash Info]\nPath="));
            assert!(text.contains("DeletionDate="));
        }

        assert_eq!(restore_from_trash(&[stored]).unwrap(), 1);
        assert_eq!(fs::read(&src).unwrap(), b"hello");
        assert!(trash_records().is_empty());
        cleanup_trash_dirs(&records);
        drop(_index);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn delete_forever_from_bin_removes_index_entry() {
        let _ui = UI_TEST_LOCK.lock().unwrap();
        let root = temp_dir();
        let _index = set_index(&root);
        let src = root.join("doomed.txt");
        fs::write(&src, b"bye").unwrap();

        delete_to_recycle_bin(&[src.clone()]).unwrap();
        let records = trash_records();
        let stored = records[0].path();
        assert!(stored.exists());

        assert_eq!(delete_forever(&[stored.clone()]).unwrap(), 1);
        assert!(!stored.exists());
        assert!(trash_records().is_empty());
        cleanup_trash_dirs(&records);
        drop(_index);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn index_write_failure_rolls_back_moved_items() {
        let _ui = UI_TEST_LOCK.lock().unwrap();
        let root = temp_dir();
        let index = root.join("index-not-a-dir");
        fs::write(&index, b"").unwrap();
        set_test_index_dir(index);
        let _index = TestIndexGuard;
        let src = root.join("a.txt");
        fs::write(&src, b"data").unwrap();

        let err = delete_to_recycle_bin(&[src.clone()]).unwrap_err();
        assert!(err.contains("索引写入失败"), "{err}");
        assert!(src.exists(), "索引失败时源必须回滚到原位置");
        assert_eq!(fs::read(&src).unwrap(), b"data");
        drop(_index);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn same_name_outside_trash_does_not_touch_trash_index() {
        let _ui = UI_TEST_LOCK.lock().unwrap();
        let root = temp_dir();
        let _index = set_index(&root);
        let trash_root = root.join("trash-root");
        fs::create_dir_all(&trash_root).unwrap();
        let stored = trash_root.join("report.txt");
        fs::write(&stored, b"in trash").unwrap();
        let record = TrashRecord {
            id: "report.txt".into(),
            name: "report.txt".into(),
            origin: root.join("old/report.txt"),
            deleted_ms: 1,
            root: trash_root,
            meta: None,
        };
        write_trash_records(std::slice::from_ref(&record)).unwrap();

        let ordinary = root.join("report.txt");
        fs::write(&ordinary, b"ordinary").unwrap();
        assert_eq!(delete_forever(&[ordinary.clone()]).unwrap(), 1);
        assert!(!ordinary.exists());
        assert!(stored.exists(), "回收站里的同名项不能被误删");
        assert_eq!(trash_records().len(), 1, "回收站索引不能被误注销");

        cleanup_trash_dirs(std::slice::from_ref(&record));
        drop(_index);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restore_failure_keeps_failed_record_in_index() {
        let _ui = UI_TEST_LOCK.lock().unwrap();
        let root = temp_dir();
        let _index = set_index(&root);
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        delete_to_recycle_bin(&[a.clone(), b.clone()]).unwrap();
        let records = trash_records();
        assert_eq!(records.len(), 2);
        let missing = records[1].path();
        fs::remove_file(&missing).unwrap();

        let err = restore_from_trash(&[records[0].path(), missing]).unwrap_err();
        assert!(!err.is_empty());
        assert!(a.exists(), "第一项已还原，应保持落地");
        let left = trash_records();
        assert_eq!(left.len(), 1, "失败项必须留在索引里以便后续重试");
        assert_eq!(left[0].id, records[1].id);

        cleanup_trash_dirs(&left);
        drop(_index);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn empty_trash_keeps_records_that_failed_to_delete() {
        let _ui = UI_TEST_LOCK.lock().unwrap();
        let root = temp_dir();
        let _index = set_index(&root);
        let good_root = root.join("good-root");
        let bad_root = root.join("bad-root");
        fs::create_dir_all(&good_root).unwrap();
        fs::create_dir_all(&bad_root).unwrap();
        let good_file = good_root.join("good.bin");
        let bad_file = bad_root.join("bad.bin");
        fs::write(&good_file, b"good").unwrap();
        fs::write(&bad_file, b"bad").unwrap();
        let bad_meta = root.join("bad-meta");
        fs::create_dir_all(&bad_meta).unwrap();
        let good = TrashRecord {
            id: "good.bin".into(),
            name: "good.bin".into(),
            origin: root.join("old/good.bin"),
            deleted_ms: 1,
            root: good_root,
            meta: None,
        };
        let bad = TrashRecord {
            id: "bad.bin".into(),
            name: "bad.bin".into(),
            origin: root.join("old/bad.bin"),
            deleted_ms: 2,
            root: bad_root,
            meta: Some(bad_meta),
        };
        write_trash_records(&[good.clone(), bad.clone()]).unwrap();

        let err = empty_trash().unwrap_err();
        assert!(!err.is_empty());
        assert!(!good_file.exists(), "成功项应被删除");
        assert!(bad_file.exists(), "失败项的文件必须保留");
        let left = trash_records();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, "bad.bin");

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn index_backup_is_used_when_primary_is_missing() {
        let _ui = UI_TEST_LOCK.lock().unwrap();
        let root = temp_dir();
        let _index = set_index(&root);
        let record = TrashRecord {
            id: "kept.bin".into(),
            name: "kept.bin".into(),
            origin: root.join("old/kept.bin"),
            deleted_ms: 1,
            root: root.join("trash-root"),
            meta: None,
        };
        write_trash_records(std::slice::from_ref(&record)).unwrap();
        fs::rename(index_path(), index_backup_path()).unwrap();

        let records = trash_records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, "kept.bin");
        drop(_index);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_four_column_index_still_resolves() {
        let _ui = UI_TEST_LOCK.lock().unwrap();
        let root = temp_dir();
        let _index = set_index(&root);
        fs::write(
            index_path(),
            "old_id\told.txt\t/tmp/old.txt\t123456\n",
        )
        .unwrap();

        let records = trash_records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, "old_id");
        assert_eq!(records[0].root, trash_dir());
        assert!(records[0].meta.is_none());
        drop(_index);
        fs::remove_dir_all(root).unwrap();
    }
}
