//! 文件操作：复制 / 移动 / 重命名 / 删除 / 新建，全部在后台线程执行并回报进度。
//!
//! 复制引擎参考 rustyfiles 的做法：先建好目录树，再把所有文件摊平成任务队列，
//! 由多个线程并发搬运（小文件分散在不同目录时收益明显）；大文件本身受磁盘限制。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// 后台复制。`id` 由归约发号，用于把进度消息对应回 UI 的进度条。
pub fn start_copy_at(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy, id: u64) {
    run_op(items, dest_dir, policy, false, id)
}

/// 后台移动（跨卷时退化为复制 + 删除）。
pub fn start_move_at(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy, id: u64) {
    run_op(items, dest_dir, policy, true, id)
}

fn run_op(items: Vec<PathBuf>, dest_dir: PathBuf, policy: ConflictPolicy, move_src: bool, id: u64) {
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
            sc.spawn(move || {
                loop {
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
                        Err(e) => errs.lock().unwrap().push(format!("{}: {e}", src.display())),
                    }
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

// ══════════════════ 回收站（应用内实现，跨平台一致） ══════════════════

/// 回收站里的一项：`id` 是回收站目录内的实际文件名，原始位置另存在索引里。
#[derive(Clone, Debug)]
pub struct TrashRecord {
    pub id: String,
    pub name: String,
    pub origin: PathBuf,
    pub deleted_ms: i64,
}

pub fn user_data_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    base.unwrap_or_else(|| PathBuf::from("."))
        .join("filemgr")
        .join("Trash")
}

pub fn trash_dir() -> PathBuf {
    user_data_dir()
}

fn index_path() -> PathBuf {
    trash_dir().join("index.tsv")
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
    let Ok(text) = fs::read_to_string(index_path()) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 {
                return None;
            }
            Some(TrashRecord {
                id: cols[0].to_string(),
                name: unesc(cols[1]),
                origin: PathBuf::from(unesc(cols[2])),
                deleted_ms: cols[3].parse().unwrap_or(0),
            })
        })
        .collect()
}

fn write_trash_records(records: &[TrashRecord]) -> Result<(), String> {
    fs::create_dir_all(trash_dir()).map_err(|e| e.to_string())?;
    let mut text = String::new();
    for r in records {
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            r.id,
            esc(&r.name),
            esc(&r.origin.to_string_lossy()),
            r.deleted_ms
        ));
    }
    fs::write(index_path(), text).map_err(|e| e.to_string())
}

fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // 跨卷时 rename 会失败，退回「复制 + 删除」。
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

pub fn delete_to_recycle_bin(paths: &[PathBuf]) -> Result<usize, String> {
    fs::create_dir_all(trash_dir()).map_err(|e| e.to_string())?;
    let mut records = trash_records();
    let stamp = now_ms();
    let mut n = 0usize;
    for (i, p) in paths.iter().enumerate() {
        let id = format!("{stamp}_{i}");
        let origin = absolute(p);
        let name = origin
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| origin.to_string_lossy().into_owned());
        move_path(&origin, &trash_dir().join(&id))?;
        records.push(TrashRecord {
            id,
            name,
            origin,
            deleted_ms: stamp,
        });
        n += 1;
    }
    write_trash_records(&records)?;
    Ok(n)
}

pub fn restore_from_trash(paths: &[PathBuf]) -> Result<usize, String> {
    let mut records = trash_records();
    let mut n = 0usize;
    for p in paths {
        let id = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(pos) = records.iter().position(|r| r.id == id) else {
            continue;
        };
        let rec = records[pos].clone();
        let mut dest = rec.origin.clone();
        if dest.exists() {
            dest = unique_path(&dest);
        }
        move_path(&trash_dir().join(&id), &dest)?;
        records.remove(pos);
        n += 1;
    }
    write_trash_records(&records)?;
    Ok(n)
}

pub fn empty_trash() -> Result<usize, String> {
    let records = trash_records();
    for r in &records {
        let p = trash_dir().join(&r.id);
        if p.is_dir() {
            let _ = fs::remove_dir_all(p);
        } else {
            let _ = fs::remove_file(p);
        }
    }
    write_trash_records(&[])?;
    Ok(records.len())
}

/// 永久删除（Shift+Delete）。
pub fn delete_forever(paths: &[PathBuf]) -> Result<usize, String> {
    // 在回收站视图里永久删除时，索引也要同步移除，避免留下幽灵条目。
    let root = trash_dir();
    let ids: Vec<String> = paths
        .iter()
        .filter(|p| p.parent() == Some(root.as_path()))
        .filter_map(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    if !ids.is_empty() {
        let mut records = trash_records();
        records.retain(|r| !ids.contains(&r.id));
        write_trash_records(&records)?;
    }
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
