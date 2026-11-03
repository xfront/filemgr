//! 后台目录扫描：读取永远不在 UI 线程发生，结果分块回投，过期任务自动退出。
//!
//! 这是 rustyfiles「10 万文件秒开且不冻结」的做法在 compose-rs 上的等价实现：
//! 每次任务有单调递增的 `token`，工作线程每读满一块就检查自己是否已过期，
//! 过期立刻丢弃；UI 只在自己的 tab 仍匹配时才吸收结果。
//!
//! 过期判定按**路径**而不是按全局计数器：否则在别的标签页里发起一次扫描，
//! 就会把这边正在跑的扫描误杀，列表永远停在半截。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use super::entry::FsEntry;

/// 一次扫描回投的批量大小：太小会让 UI 频繁重组，太大则首屏变慢。
const CHUNK: usize = 512;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
static INBOX: Mutex<Vec<ScanMsg>> = Mutex::new(Vec::new());
/// 每个标签页在每个目录上最近一次的扫描 token（按 tab 归属，互不干扰）。
static LATEST: Mutex<Option<HashMap<(u64, PathBuf), u64>>> = Mutex::new(None);
/// 最近一次递归搜索的 token：同一时刻只保留最新的那次。
static LATEST_SEARCH: AtomicU64 = AtomicU64::new(1);

/// 登记本次扫描；同一路径上更新的 token 会让旧任务退出。
fn claim(owner: u64, path: &Path, token: u64) {
    let mut guard = LATEST.lock().unwrap();
    let map = guard.get_or_insert_with(HashMap::new);
    let key = (owner, path.to_path_buf());
    if map.get(&key).copied().unwrap_or(0) < token {
        map.insert(key, token);
    }
}

fn superseded(owner: u64, path: &Path, token: u64) -> bool {
    let guard = LATEST.lock().unwrap();
    match guard.as_ref() {
        Some(map) => map.get(&(owner, path.to_path_buf())).copied().unwrap_or(token) > token,
        None => false,
    }
}

#[derive(Clone, Debug)]
pub enum ScanMsg {
    /// 一批条目（`done` 表示该目录读完，`error` 为不可读原因）。
    Chunk {
        token: u64,
        path: PathBuf,
        entries: Vec<FsEntry>,
        done: bool,
        error: Option<String>,
    },
    /// 目录大小统计结果（右键「计算大小」按需触发）。
    DirSize { path: PathBuf, size: u64 },
    /// 递归搜索结果（分批回投，`done` 表示遍历结束）。
    Search {
        token: u64,
        hits: Vec<FsEntry>,
        done: bool,
        scanned: u64,
    },
}

fn push(msg: ScanMsg) {
    INBOX.lock().unwrap().push(msg);
    // 唤醒宿主继续泵帧，结果才会被 drain。
    compose::runtime::post_to_main(|| {});
}

/// 取出并清空待处理消息（只在 UI 线程调用）。
pub fn drain() -> Vec<ScanMsg> {
    std::mem::take(&mut *INBOX.lock().unwrap())
}

/// 异步读取目录。`owner` 是发起它的标签页 id，用于隔离互不相干的扫描。
pub fn start_scan(owner: u64, path: &Path) -> u64 {
    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed) + 1;
    claim(owner, path, token);
    let target = path.to_path_buf();
    let show_hidden = SHOW_HIDDEN.with(|c| c.get());
    std::thread::spawn(move || {
        let mut buf: Vec<FsEntry> = Vec::with_capacity(CHUNK);
        let mut error = None;
        match std::fs::read_dir(&target) {
            Ok(rd) => {
                for de in rd.flatten() {
                    let e = super::entry::entry_from(&de);
                    if show_hidden || !e.hidden {
                        buf.push(e);
                    }
                    if buf.len() >= CHUNK {
                        // 只在切块处检查，避免每条目一次加锁；被取代后最多再投一块。
                        if superseded(owner, &target, token) {
                            return;
                        }
                        push(ScanMsg::Chunk {
                            token,
                            path: target.clone(),
                            entries: std::mem::take(&mut buf),
                            done: false,
                            error: None,
                        });
                        buf = Vec::with_capacity(CHUNK);
                    }
                }
            }
            Err(err) => error = Some(err.to_string()),
        }
        if superseded(owner, &target, token) {
            return;
        }
        push(ScanMsg::Chunk {
            token,
            path: target,
            entries: std::mem::take(&mut buf),
            done: true,
            error,
        });
    });
    token
}

thread_local! {
    /// 「显示隐藏文件」开关（UI 线程写，扫描线程在发起时快照读取）。
    static SHOW_HIDDEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn set_show_hidden(on: bool) {
    SHOW_HIDDEN.with(|c| c.set(on));
}

/// 按需统计目录大小（右键菜单 / 详情面板「计算大小」）。
pub fn start_dir_size(path: PathBuf) {
    std::thread::spawn(move || {
        let size = dir_size(&path, 0);
        push(ScanMsg::DirSize { path, size });
    });
}

fn dir_size(path: &Path, depth: u32) -> u64 {
    let mut sum = 0u64;
    let Ok(rd) = std::fs::read_dir(path) else {
        return 0;
    };
    for de in rd.flatten() {
        match de.metadata() {
            Ok(md) => {
                if md.is_dir() && depth < 12 {
                    sum += dir_size(&de.path(), depth + 1);
                } else if md.is_file() {
                    sum += md.len();
                }
            }
            Err(_) => {}
        }
    }
    sum
}

/// 主动结束某次递归搜索（标签页关掉或导航离开时调用，省掉无用的后台遍历）。
pub fn cancel_search(token: u64) {
    LATEST_SEARCH.fetch_max(token + 1, Ordering::Relaxed);
}

/// 递归搜索（限量 + 跳过重解析点，避免 junction 死循环）。
pub fn start_search(root: PathBuf, query: String) -> u64 {
    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed) + 1;
    // 搜索只被「下一次搜索」取代，别的标签页导航不该打断它（用独立的计数器判定）。
    LATEST_SEARCH.fetch_max(token, Ordering::Relaxed);
    std::thread::spawn(move || {
        let mut stack = vec![root];
        let mut buf: Vec<FsEntry> = Vec::with_capacity(CHUNK);
        let mut scanned = 0u64;
        while let Some(dir) = stack.pop() {
            if LATEST_SEARCH.load(Ordering::Relaxed) > token {
                return;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for de in rd.flatten() {
                scanned += 1;
                if scanned % 4096 == 0 && LATEST_SEARCH.load(Ordering::Relaxed) > token {
                    return;
                }
                let e = super::entry::entry_from(&de);
                if e.is_link {
                    continue; // 不跟随符号链接 / junction
                }
                if super::entry::matches_query(&e, &query) {
                    buf.push(e.clone());
                    if buf.len() >= CHUNK {
                        push(ScanMsg::Search {
                            token,
                            hits: std::mem::take(&mut buf),
                            done: false,
                            scanned,
                        });
                    }
                }
                if e.is_dir {
                    stack.push(e.path);
                }
            }
        }
        push(ScanMsg::Search {
            token,
            hits: std::mem::take(&mut buf),
            done: true,
            scanned,
        });
    });
    token
}
