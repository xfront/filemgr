//! 文件操作：复制 / 移动 / 重命名 / 删除 / 新建，全部在后台线程执行并回报进度。
//!
//! 复制引擎参考 rustyfiles 的做法：先建好目录树，再把所有文件摊平成任务队列，
//! 由多个线程并发搬运（小文件分散在不同目录时收益明显）；大文件本身受磁盘限制。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub enum ConflictPolicy {
    /// 跳过目标同名项。
    Skip,
    /// 覆盖。
    Overwrite,
    /// 保留两者（`名称 - 副本.ext`）。
    KeepBoth,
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
    },
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static INBOX: Mutex<Vec<OpMsg>> = Mutex::new(Vec::new());

fn push(msg: OpMsg) {
    INBOX.lock().unwrap().push(msg);
    compose::runtime::post_to_main(|| {});
}

pub fn drain() -> Vec<OpMsg> {
    std::mem::take(&mut *INBOX.lock().unwrap())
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
}

impl UndoStep {
    /// `forward = true` 重放操作，`false` 回退操作。
    pub fn apply(&self, forward: bool) -> Result<usize, String> {
        let mut n = 0usize;
        match self {
            Self::Renames(v) | Self::Moves(v) | Self::Copies(v) => {
                for (a, b) in v {
                    let (src, dst) = if forward { (a, b) } else { (b, a) };
                    if matches!(self, Self::Copies(_)) && !forward {
                        remove_any(dst)?;
                    } else if matches!(self, Self::Copies(_)) {
                        copy_tree(src, dst)?;
                    } else {
                        ensure_parent(dst)?;
                        fs::rename(src, dst).map_err(|e| e.to_string())?;
                    }
                    n += 1;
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

/// 同步递归复制（撤销/重做用，规模通常很小）。
pub fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    if src.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for de in fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            copy_tree(&de.path(), &dst.join(de.file_name()))?;
        }
        Ok(())
    } else {
        copy_file(src, dst, 0)
    }
}

fn ensure_parent(p: &Path) -> Result<(), String> {
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 目标目录下可用的「保留两者」名字：`报告.docx` → `报告 - 副本.docx` → `报告 - 副本 (2).docx`。
pub fn keep_both_name(dir: &Path, name: &str) -> String {
    let (stem, ext) = split_name(name);
    let mut cand = format!("{stem} - 副本{ext}");
    let mut i = 2;
    while dir.join(&cand).exists() {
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

/// 后台复制。`id` 用于把进度消息对应回 UI 的进度条。
pub fn start_copy(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy) -> u64 {
    run_op(items, dest_dir, policy, false)
}

/// 后台移动（跨卷时退化为复制 + 删除）。
pub fn start_move(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy) -> u64 {
    run_op(items, dest_dir, policy, true)
}

fn run_op(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy, move_src: bool) -> u64 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed) + 1;
    std::thread::spawn(move || {
        let result = do_transfer(&items, &dest_dir, &policy, move_src, id);
        match result {
            Ok((ok, errors)) => push(OpMsg::Finished { id, ok, errors }),
            Err(e) => push(OpMsg::Finished {
                id,
                ok: 0,
                errors: vec![e],
            }),
        }
    });
    id
}

fn do_transfer(
    items: &[PathBuf],
    dest_dir: &Path,
    policy: &ConflictPolicy,
    move_src: bool,
    id: u64,
) -> Result<(usize, Vec<String>), String> {
    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    // 1) 规划：目录树先建，文件摊平成队列。
    let mut dirs: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut files: Vec<(PathBuf, PathBuf, u64)> = Vec::new();
    let mut total_bytes = 0u64;
    let mut errors: Vec<String> = Vec::new();
    let mut ok = 0usize;
    for src in items {
        let raw_name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".into());
        let name = resolve_name(dest_dir, &raw_name, policy);
        let Some(name) = name else {
            ok += 1; // Skip 策略：视为已处理
            continue;
        };
        let dst = dest_dir.join(&name);
        // 原地操作（同目录 + 覆盖）会让 dst == src：copy_file 先截断再读，等于把文件清空，
        // 移动还会顺手删源。这种项直接当无处理掉，和「不能把文件移动到自身」一致。
        if dst == *src {
            ok += 1;
            continue;
        }
        if src.is_dir() {
            plan_dir(src, &dst, &mut dirs, &mut files, &mut total_bytes);
        } else {
            let len = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
            total_bytes += len;
            files.push((src.clone(), dst.clone(), len));
        }
    }
    for (s, d) in &dirs {
        if let Err(e) = fs::create_dir_all(d) {
            errors.push(format!("{}: {e}", d.display()));
        } else {
            let _ = s;
        }
    }
    // 2) 并发搬运文件。
    let queue = Mutex::new(files);
    let errs = Mutex::new(Vec::<String>::new());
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
            sc.spawn(move || loop {
                let task = { q.lock().unwrap().pop() };
                let Some((src, dst, len)) = task else { break };
                match copy_file(&src, &dst, len) {
                    Ok(()) => {
                        counter.fetch_add(len, Ordering::Relaxed);
                        push(OpMsg::Progress {
                            id,
                            done_bytes: counter.load(Ordering::Relaxed),
                            total_bytes,
                            current: dst
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        });
                    }
                    Err(e) => errs
                        .lock()
                        .unwrap()
                        .push(format!("{}: {e}", src.display())),
                }
            });
        }
    });
    errors.extend(errs.into_inner().unwrap());
    // 3) 移动语义：源端删除（自底向上）。
    if move_src {
        for src in items {
            if let Err(e) = remove_if_moved(src, dest_dir) {
                errors.push(format!("{}: {e}", src.display()));
            } else {
                ok += 1;
            }
        }
    } else {
        ok += items.len();
    }
    Ok((ok, errors))
}

fn resolve_name(dir: &Path, name: &str, policy: &ConflictPolicy) -> Option<String> {
    let dst = dir.join(name);
    if !dst.exists() {
        return Some(name.to_string());
    }
    match policy {
        ConflictPolicy::Skip => None,
        ConflictPolicy::Overwrite => Some(name.to_string()),
        ConflictPolicy::KeepBoth => Some(keep_both_name(dir, name)),
    }
}

fn plan_dir(
    src: &Path,
    dst: &Path,
    dirs: &mut Vec<(PathBuf, PathBuf)>,
    files: &mut Vec<(PathBuf, PathBuf, u64)>,
    total: &mut u64,
) {
    dirs.push((src.to_path_buf(), dst.to_path_buf()));
    let Ok(rd) = fs::read_dir(src) else { return };
    for de in rd.flatten() {
        let child_src = de.path();
        let child_dst = dst.join(de.file_name());
        if child_src.is_dir() {
            plan_dir(&child_src, &child_dst, dirs, files, total);
        } else {
            let len = de.metadata().map(|m| m.len()).unwrap_or(0);
            *total += len;
            files.push((child_src, child_dst, len));
        }
    }
}

fn copy_file(src: &Path, dst: &Path, _len: u64) -> Result<(), String> {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let mut r = fs::File::open(src).map_err(|e| e.to_string())?;
    let mut w = fs::File::create(dst).map_err(|e| e.to_string())?;
    std::io::copy(&mut r, &mut w).map_err(|e| e.to_string())?;
    Ok(())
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

/// 删除到回收站（Windows 走 SHFileOperationW，其它平台直接删除）。
pub fn delete_to_recycle_bin(paths: &[PathBuf]) -> Result<usize, String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::{
            SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FO_DELETE, SHFILEOPSTRUCTW,
        };
        // pFrom 需要双 null 结尾的宽字符列表。
        let mut joined: Vec<u16> = Vec::new();
        for p in paths {
            joined.extend(p.to_string_lossy().encode_utf16());
            joined.push(0);
        }
        joined.push(0);
        let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
        op.hwnd = std::ptr::null_mut();
        op.wFunc = FO_DELETE;
        op.pFrom = joined.as_ptr();
        op.pTo = std::ptr::null();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;
        let code = unsafe { SHFileOperationW(&mut op) };
        if code == 0 {
            return Ok(paths.len());
        }
        // 回收站不可用（网络盘等）时退回永久删除由上层决定。
        return Err(format!("删除失败（代码 {code}）"));
    }
    #[cfg(not(windows))]
    {
        let mut n = 0usize;
        for p in paths {
            if p.is_dir() {
                fs::remove_dir_all(p).map_err(|e| e.to_string())?;
            } else {
                fs::remove_file(p).map_err(|e| e.to_string())?;
            }
            n += 1;
        }
        Ok(n)
    }
}

/// 永久删除（Shift+Delete）。
pub fn delete_forever(paths: &[PathBuf]) -> Result<usize, String> {
    let mut n = 0usize;
    for p in paths {
        if p.is_dir() {
            fs::remove_dir_all(p).map_err(|e| e.to_string())?;
        } else {
            fs::remove_file(p).map_err(|e| e.to_string())?;
        }
        n += 1;
    }
    Ok(n)
}
