//! 归约：应用里唯一会改状态的地方。
//!
//! 每个分支只做两件事——改 `Model` 的字段、返回要交给世界的 `Effect`。这里没有文件系统
//! 调用、没有窗口 API、没有 `compose::` 运行时接口（`places::has_recycle_bin` 这类只是编译期
//! 常量判断，不算），所以任何一条状态变化都能在本地推理出来。
//!
//! 改了状态的分支必须调用 `touch()`：`store` 靠 `Model::stamp` 决定要不要让视图重组。
//! 忘记 touch 的症状是「点了没反应」，多余的 touch 只是多重组一帧。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::fs::entry::{FsEntry, SortKey, matches_query, sort_indices};
use crate::fs::open_with::{self as open_with_fs, OpenWithApp};
use crate::fs::ops::{self, ConflictPolicy, UndoStep};
use crate::fs::places;
use crate::i18n::t;
use crate::state::{
    ClipKind, ConflictReq, Field, Model, OpenWithReq, Progress, Tab, ViewMode, is_home, is_this_pc,
    is_trash, is_virtual,
};

use super::intent::PendingOp;
use super::{Effect, Intent};

/// 传输可能在一个帧内完成；让进度模态框至少可见这么久，避免刚开就消失。
const MIN_PROGRESS_VISIBLE_MS: i64 = 600;

/// 唯一入口：改模型，返回效果。
pub fn reduce(m: &mut Model, intent: Intent) -> Vec<Effect> {
    // 只有键盘导航要主动滚动；鼠标点选/框选的行本就在视口内，别让自动滚动把列表拽走。
    match &intent {
        Intent::MoveFocus { .. } | Intent::JumpFocus(_) | Intent::TypeAhead(_) => {
            m.focus_scroll = true;
        }
        Intent::ClickRow { .. }
        | Intent::Marquee { .. }
        | Intent::SelectPath(_)
        | Intent::ClearSelection => {
            m.focus_scroll = false;
        }
        _ => {}
    }
    match intent {
        Intent::Startup => startup(m),
        Intent::Navigate(p) => navigate(m, p),
        Intent::Open { path, is_dir } => open(m, path, is_dir),
        Intent::OpenInNewTab(p) => new_tab(m, Some(p)),
        Intent::OpenFocused => match focus_or_none(m) {
            None => Vec::new(),
            Some((path, is_dir)) => open(m, path, is_dir),
        },
        Intent::FocusSearch => vec![Effect::FocusField(Field::Search)],
        Intent::OpenExternal(p) => vec![Effect::OpenWithOs {
            path: p.unwrap_or_else(|| m.tab().path.clone()),
            what: "打开",
        }],
        Intent::OpenWith(paths) => open_with(m, paths),
        Intent::OpenWithApps { paths, apps } => open_with_apps(m, paths, apps),
        Intent::OpenWithApp { paths, app } => {
            vec![Effect::LaunchOpenWith { paths, app }]
        }
        Intent::SelectOpenWithApp(i) => select_open_with_app(m, i),
        Intent::SetOpenWithDefault(on) => set_open_with_default(m, on),
        Intent::ConfirmOpenWith => confirm_open_with(m),
        Intent::CancelOpenWith => {
            m.open_with = None;
            touch(m);
            Vec::new()
        }
        Intent::OpenTerminal(p) => {
            vec![Effect::OpenTerminal(
                p.unwrap_or_else(|| m.tab().path.clone()),
            )]
        }
        Intent::Reveal(p) => vec![Effect::Reveal(p.unwrap_or_else(|| m.tab().path.clone()))],
        Intent::CopyPath(p) => {
            let text = p
                .unwrap_or_else(|| m.tab().path.clone())
                .to_string_lossy()
                .into_owned();
            let mut fx = toast(m, "已复制路径".into());
            fx.push(Effect::WriteClipboard(text));
            fx
        }
        Intent::Back => back(m),
        Intent::Forward => forward(m),
        Intent::Up => up(m),
        Intent::Refresh => reload(m),
        Intent::ToggleTree(p) => toggle_tree(m, p),
        Intent::NewTab(p) => new_tab(m, p),
        Intent::CloseTab(i) => close_tab(m, i),
        Intent::CloseOtherTabs(i) => close_other_tabs(m, i),
        Intent::ActivateTab(i) => activate_tab(m, i),
        Intent::MoveTab { from, to } => move_tab(m, from, to),
        Intent::SortBy(k) => set_sort(m, k),
        Intent::SortAscending(on) => {
            m.tab_mut().sort.asc = on;
            rebuild(m)
        }
        Intent::FoldersFirst(on) => {
            m.tab_mut().sort.folders_first = on;
            rebuild(m)
        }
        Intent::SetViewMode(v) => {
            m.tab_mut().view_mode = v;
            touch(m);
            vec![Effect::SaveViewMode { mode: v }]
        }
        Intent::ZoomReset => set_view(m, ViewMode::Details),
        Intent::SetCategory(c) => {
            m.tab_mut().category = c;
            rebuild(m)
        }
        Intent::Query(q) => set_query(m, q),
        Intent::SearchRecursive(q) => search_recursive(m, q),
        Intent::ToggleHidden => toggle_hidden(m),
        Intent::TogglePreview => {
            m.show_preview = !m.show_preview;
            touch(m);
            Vec::new()
        }
        Intent::ToggleDark => {
            m.dark = !m.dark;
            touch(m);
            vec![Effect::SetDark(m.dark)]
        }
        Intent::SetTheme(id) => vec![Effect::SetTheme(id)],
        Intent::SetLiquidGlass(on) => vec![Effect::SetLiquidGlass(on)],
        Intent::SetLanguage(lang) => vec![Effect::SetLanguage(lang)],
        Intent::ClickRow { row, ctrl, shift } => click_row(m, row, ctrl, shift),
        Intent::SelectPath(p) => select_only(m, p),
        Intent::ClearSelection => {
            let tab = m.tab_mut();
            tab.selected.clear();
            tab.anchor = None;
            touch(m);
            Vec::new()
        }
        Intent::SelectAll => select_all(m, false),
        Intent::InvertSelection => select_all(m, true),
        Intent::Marquee { paths, add } => marquee(m, paths, add),
        Intent::MoveFocus {
            delta,
            extend,
            page,
        } => move_focus(m, delta, extend, page),
        Intent::JumpFocus(i) => click_row(m, i, false, false),
        Intent::TypeAhead(ch) => type_ahead(m, ch),
        Intent::BeginRename(row) => begin_rename(m, row),
        Intent::RenameFocused => {
            let row = focus_or_first(m);
            begin_rename(m, row)
        }
        Intent::CommitRename { path, name } => commit_rename(m, path, name),
        Intent::CancelRename => {
            m.tab_mut().renaming = None;
            touch(m);
            vec![Effect::BlurText]
        }
        Intent::BeginAddress => begin_address(m),
        Intent::EndAddress { apply, text } => end_address(m, apply, text),
        Intent::CopySelection { cut } => copy_selection(m, cut),
        Intent::Paste => paste(m),
        Intent::DropItems { kind, items, dest } => drop_items(m, kind, items, dest),
        Intent::ConflictsChecked { op, conflicts } => conflicts_checked(m, op, conflicts),
        Intent::Delete { permanent } => delete(m, permanent),
        Intent::RestoreFromBin => {
            let paths = selected(m);
            if paths.is_empty() {
                return Vec::new();
            }
            vec![Effect::RestoreFromBin { paths }]
        }
        Intent::EmptyTrash => vec![Effect::EmptyTrash],
        Intent::NewFolder => create(m, "新建文件夹", true, true),
        Intent::NewFile { name } => create(m, &name, false, false),
        Intent::Properties(p) => show_props(m, p),
        Intent::CloseProperties => {
            m.props = None;
            touch(m);
            Vec::new()
        }
        Intent::QuickLook => quick_look(m),
        Intent::ComputeSize(p) => compute_size(m, p),
        Intent::Undo => step(m, false),
        Intent::Redo => step(m, true),
        Intent::Escape => escape(m),
        Intent::DismissToast => {
            m.toast = None;
            m.toast_gen += 1;
            touch(m);
            Vec::new()
        }
        Intent::ResolveConflict(policy) => resolve_conflict(m, policy),
        Intent::CancelConflict => {
            m.conflict = None;
            touch(m);
            Vec::new()
        }
        Intent::AnswerPurge(yes) => answer_purge(m, yes),
        Intent::MinimizeWindow => vec![Effect::Minimize],
        Intent::ToggleMaximize => vec![Effect::SetMaximized(!m.maximized)],
        Intent::CloseWindow => vec![Effect::Close],
        Intent::WindowMaximized(on) => {
            if m.maximized == on {
                return Vec::new();
            }
            m.maximized = on;
            touch(m);
            Vec::new()
        }
        Intent::ShellReady => vec![Effect::ApplyWindowStyle],
        Intent::FrameTick => frame_tick(m),
        Intent::ScanChunk {
            token,
            path,
            entries,
            done,
            error,
        } => scan_chunk(m, token, path, entries, done, error),
        Intent::DirSize { path, size } => {
            for tab in &mut m.tabs {
                if let Some(e) = tab.entries.iter_mut().find(|e| e.path == path) {
                    e.size = size;
                    e.size_known = true;
                }
            }
            touch(m);
            Vec::new()
        }
        Intent::SearchHits {
            token,
            hits,
            done,
            scanned,
        } => {
            let mut touched = false;
            for tab in &mut m.tabs {
                if !tab.search.as_ref().is_some_and(|s| s.token == token) {
                    continue;
                }
                if let Some(s) = tab.search.as_mut() {
                    s.hits.extend(hits.iter().cloned());
                    s.scanned = scanned;
                    s.done = done;
                }
                rebuild_tab(tab);
                touched = true;
            }
            if touched {
                touch(m);
            }
            Vec::new()
        }
        Intent::TransferProgress {
            id,
            done,
            total,
            current,
        } => {
            match m.progress.as_mut() {
                Some(p) if p.id == id => {
                    // 多个 worker 的进度消息可能乱序到达：字节数只前进、不倒退。
                    p.done = p.done.max(done);
                    p.total = total;
                    p.current = current;
                    touch(m);
                }
                _ => return Vec::new(),
            }
            Vec::new()
        }
        Intent::TransferFinished {
            id,
            ok,
            errors,
            records,
            cancelled,
        } => transfer_finished(m, id, ok, errors, records, cancelled),
        Intent::PauseTransfer { id } => {
            match m.progress.as_mut() {
                Some(p) if p.id == id && !p.paused => {
                    p.paused = true;
                    touch(m);
                    vec![Effect::PauseTransfer { id }]
                }
                _ => Vec::new(),
            }
        }
        Intent::ResumeTransfer { id } => {
            match m.progress.as_mut() {
                Some(p) if p.id == id && p.paused => {
                    p.paused = false;
                    touch(m);
                    vec![Effect::ResumeTransfer { id }]
                }
                _ => Vec::new(),
            }
        }
        Intent::CancelTransfer { id } => {
            // 只中止还在跑的那一次，旧进度对话框的点击不能误伤新传输。
            if m.progress.as_ref().is_some_and(|p| p.id == id) {
                if let Some(p) = m.progress.as_mut() {
                    p.paused = false;
                }
                vec![Effect::CancelTransfer { id }]
            } else {
                Vec::new()
            }
        }
        Intent::Renamed { from, result } => renamed(m, from, result),
        Intent::Created {
            result,
            is_dir,
            rename_after,
        } => created(m, result, is_dir, rename_after),
        Intent::DeletedToBin { result, count } => deleted(m, result, count, true),
        Intent::DeletedForever { result, count } => deleted(m, result, count, false),
        Intent::RestoredFromBin { result, count } => match result {
            Ok(done) => {
                let mut fx = toast(m, format!("已还原 {done}/{count} 项"));
                fx.extend(reload(m));
                fx
            }
            Err(e) => toast(m, format!("还原失败：{e}")),
        },
        Intent::EmptiedTrash { result } => match result {
            Ok(done) => {
                let mut fx = toast(m, format!("已清空回收站（{done} 项）"));
                fx.extend(reload(m));
                fx
            }
            Err(e) => toast(m, format!("清空回收站失败：{e}")),
        },
        Intent::StepApplied { result, forward } => step_applied(m, result, forward),
        Intent::ExternalDone { what, result } => match result {
            Ok(()) => Vec::new(),
            Err(e) => toast(m, format!("{what}失败：{e}")),
        },
        Intent::ToastExpired { seq } => {
            if m.toast_gen != seq || m.toast.is_none() {
                return Vec::new();
            }
            m.toast = None;
            touch(m);
            Vec::new()
        }
    }
}

// ══════════════════════════════ 公共小工具 ══════════════════════════════

/// 标记「这一轮归约改了状态」，`store` 据此在排空队列后重组一次。
fn touch(m: &mut Model) {
    m.stamp = m.stamp.wrapping_add(1);
}

/// 给后台任务发号：扫描、搜索、传输共用一个单调计数器，所以旧任务能被可靠地认出来。
fn alloc(m: &mut Model) -> u64 {
    m.next_token = m.next_token.wrapping_add(1);
    m.next_token
}

/// 弹提示气泡：改状态 + 挂一个只认自己代次的定时器。
fn toast(m: &mut Model, text: String) -> Vec<Effect> {
    m.toast = Some(text);
    m.toast_gen += 1;
    let seq = m.toast_gen;
    touch(m);
    vec![Effect::ToastTimer { seq }]
}

/// 按当前 query / 筛选器 / 排序重建可见行；递归搜索结果也走同一套规则。
fn rebuild_tab(tab: &mut Tab) {
    let q = tab.query.clone();
    let cat = tab.category;
    let idx = if let Some(s) = &tab.search {
        let mut idx: Vec<usize> = (0..s.hits.len())
            .filter(|&i| matches_query(&s.hits[i], &q) && cat.accepts(&s.hits[i]))
            .collect();
        sort_indices(&mut idx, &s.hits, tab.sort);
        idx
    } else {
        let mut idx: Vec<usize> = (0..tab.entries.len())
            .filter(|&i| {
                (q.is_empty() || matches_query(&tab.entries[i], &q)) && cat.accepts(&tab.entries[i])
            })
            .collect();
        sort_indices(&mut idx, &tab.entries, tab.sort);
        idx
    };
    tab.view = idx;
}

fn rebuild(m: &mut Model) -> Vec<Effect> {
    rebuild_tab(m.tab_mut());
    touch(m);
    Vec::new()
}

/// 选中的路径，按可见行顺序。
fn selected(m: &Model) -> Vec<PathBuf> {
    let tab = m.tab();
    (0..tab.row_count())
        .filter_map(|i| tab.row(i))
        .filter(|e| tab.selected.contains(&e.path))
        .map(|e| e.path.clone())
        .collect()
}

fn focus_or_first(m: &Model) -> usize {
    let tab = m.tab();
    match tab.focus.clone() {
        Some(f) => tab.index_of(&f).unwrap_or(0),
        None => 0,
    }
}

/// 焦点行的 (路径, 是否目录)；焦点不在可见行里就没有可打开的东西。
fn focus_or_none(m: &Model) -> Option<(PathBuf, bool)> {
    let tab = m.tab();
    let p = tab.focus.clone()?;
    let e = tab.row(tab.index_of(&p)?)?;
    Some((e.path.clone(), e.is_dir))
}

/// 标签页要显示的内容：虚拟页就地填数据，真实目录发一次后台扫描。
fn fill(m: &mut Model, fx: &mut Vec<Effect>) {
    // 应用级默认视图从外部配置读入，新目录 / 新标签 / 重启都沿用最后一次选择。
    let default_view = crate::state::default_view_mode();
    if m.tab().view_mode != default_view {
        m.tab_mut().view_mode = default_view;
    }
    let tab = m.tab();
    let (id, path) = (tab.id, tab.path.clone());
    let vpath = path.to_string_lossy().into_owned();
    // 侧栏树同步展开到当前项：把选中路径所在的那条链先展开。
    reveal_tree(m, &path);
    if vpath == places::TRASH_VIRTUAL {
        let tab = m.tab_mut();
        tab.entries = places::trash_entries();
        rebuild_tab(tab);
        tab.loading = false;
        tab.token = u64::MAX;
        return;
    }
    if is_this_pc(&path) {
        let tab = m.tab_mut();
        tab.entries = places::volume_entries();
        tab.view = (0..tab.entries.len()).collect();
        tab.loading = false;
        tab.token = u64::MAX;
        return;
    }
    let token = alloc(m);
    let show_hidden = m.show_hidden;
    let tab = m.tab_mut();
    tab.token = token;
    tab.loading = true;
    fx.push(Effect::ScanDirectory {
        token,
        tab: id,
        path,
        show_hidden,
    });
}

/// 把标签页切到 `path`：清空现场、按需后台扫描。`keep_history` 决定是否记录前进 / 后退。
fn load(m: &mut Model, path: PathBuf, keep_history: bool) -> Vec<Effect> {
    let mut fx = Vec::new();
    let tab = m.tab_mut();
    stop_search(tab, &mut fx);
    // Tab::new 会整页重置，历史、视图设置与侧栏树展开态要在外侧留一份再接回来。
    let (id, mut back, mut fwd, mode, sort, tree) = (
        tab.id,
        tab.back.clone(),
        tab.forward.clone(),
        tab.view_mode,
        tab.sort,
        tab.tree_expanded.clone(),
    );
    if keep_history && tab.path != path {
        back.push(tab.path.clone());
        if back.len() > 250 {
            back.remove(0);
        }
        fwd.clear();
    }
    *tab = Tab::new(id, path);
    tab.back = back;
    tab.forward = fwd;
    tab.view_mode = mode;
    tab.sort = sort;
    tab.tree_expanded = tree;
    fill(m, &mut fx);
    touch(m);
    fx
}

/// 原地重读当前目录：保留前进 / 后退历史与视图方式，其余现场全部重建。
fn reload(m: &mut Model) -> Vec<Effect> {
    let tab = m.tab();
    let (id, path, back, fwd, mode, sort, tree) = (
        tab.id,
        tab.path.clone(),
        tab.back.clone(),
        tab.forward.clone(),
        tab.view_mode,
        tab.sort,
        tab.tree_expanded.clone(),
    );
    let mut fx = Vec::new();
    let tab = m.tab_mut();
    stop_search(tab, &mut fx);
    *tab = Tab::new(id, path);
    tab.back = back;
    tab.forward = fwd;
    tab.view_mode = mode;
    tab.sort = sort;
    tab.tree_expanded = tree;
    fill(m, &mut fx);
    touch(m);
    fx
}

/// 标签页换内容或被关掉时，停掉它还在跑的递归搜索：结果已经没人收了。
fn stop_search(tab: &Tab, fx: &mut Vec<Effect>) {
    if let Some(s) = &tab.search {
        if !s.done {
            fx.push(Effect::CancelSearch {
                token: s.token,
                owner: tab.id,
            });
        }
    }
}

/// 历史前进 / 后退专用：把当前路径记进另一侧历史，装载目标但保留两份历史。
fn jump(m: &mut Model, next: PathBuf, backward: bool) -> Vec<Effect> {
    let (id, cur, mut back, mut fwd, mode, sort, tree) = {
        let tab = m.tab_mut();
        let cur = tab.path.clone();
        (
            tab.id,
            cur,
            tab.back.clone(),
            tab.forward.clone(),
            tab.view_mode,
            tab.sort,
            tab.tree_expanded.clone(),
        )
    };
    if backward {
        fwd.push(cur);
    } else {
        back.push(cur);
    }
    m.address_text = next.to_string_lossy().into_owned();
    let mut fx = Vec::new();
    let tab = m.tab_mut();
    stop_search(tab, &mut fx);
    *tab = Tab::new(id, next);
    tab.back = back;
    tab.forward = fwd;
    tab.view_mode = mode;
    tab.sort = sort;
    tab.tree_expanded = tree;
    fill(m, &mut fx);
    touch(m);
    fx
}

// ══════════════════════════════ 导航与标签页 ══════════════════════════════

fn startup(m: &mut Model) -> Vec<Effect> {
    if m.booted {
        return Vec::new();
    }
    m.booted = true;
    let mut fx = Vec::new();
    fill(m, &mut fx);
    fx
}

fn navigate(m: &mut Model, path: PathBuf) -> Vec<Effect> {
    let fx = load(m, path.clone(), true);
    m.address_text = path.to_string_lossy().into_owned();
    m.address_edit = false;
    m.recent.retain(|p| *p != path);
    m.recent.insert(0, path.clone());
    m.recent.truncate(12);
    fx
}

/// 把 `path` 在侧栏树里的整条祖先链（含所属磁盘与「此电脑」）标成展开，
/// 好让当前项一进来就可见。主页是侧栏的可展开树节点，单独处理。
fn reveal_tree(m: &mut Model, path: &Path) {
    if is_home(path) {
        m.tab_mut().tree_expanded.insert(path.to_path_buf());
        return;
    }
    let tree = &mut m.tab_mut().tree_expanded;
    tree.insert(PathBuf::from(places::THIS_PC));
    if is_this_pc(path) {
        return;
    }
    for a in path.ancestors() {
        tree.insert(a.to_path_buf());
    }
}

/// 侧栏树：翻转当前标签页里某个节点的展开态，并让右侧内容同步显示该节点。
/// 点箭头收起 / 展开都要把右侧面板导航过去；但 navigate→fill→reveal_tree 会强制
/// 把该节点重新展开，所以先记下点击前的状态，导航后若这次是「折叠」再把它移回折叠。
fn toggle_tree(m: &mut Model, p: PathBuf) -> Vec<Effect> {
    let was_expanded = m.tab().tree_expanded.contains(&p);
    let fx = navigate(m, p.clone());
    if was_expanded {
        m.tab_mut().tree_expanded.remove(&p);
    }
    touch(m);
    fx
}

fn back(m: &mut Model) -> Vec<Effect> {
    let Some(prev) = m.tab_mut().back.pop() else {
        return Vec::new();
    };
    jump(m, prev, true)
}

fn forward(m: &mut Model) -> Vec<Effect> {
    let Some(next) = m.tab_mut().forward.pop() else {
        return Vec::new();
    };
    jump(m, next, false)
}

fn up(m: &mut Model) -> Vec<Effect> {
    let cur = m.tab().path.clone();
    if is_this_pc(&cur) {
        return Vec::new();
    }
    match places::parent_dir(&cur) {
        Some(p) => navigate(m, p),
        None => Vec::new(),
    }
}

fn open(m: &mut Model, path: PathBuf, is_dir: bool) -> Vec<Effect> {
    if is_dir {
        return navigate(m, path);
    }
    let ext = open_with_fs::extension(&path);
    match crate::state::default_open_with(&ext) {
        Some(app_id) => vec![Effect::OpenWithDefault { path, app_id }],
        None => vec![Effect::OpenWithOs {
            path,
            what: "打开",
        }],
    }
}

fn open_with(m: &mut Model, paths: Vec<PathBuf>) -> Vec<Effect> {
    let paths = if paths.is_empty() { selected(m) } else { paths };
    if paths.is_empty() {
        return toast(m, "请先选择文件".into());
    }
    vec![Effect::ListOpenWithApps { paths }]
}

fn open_with_apps(m: &mut Model, paths: Vec<PathBuf>, mut apps: Vec<OpenWithApp>) -> Vec<Effect> {
    if apps.is_empty() {
        apps.push(open_with_fs::system_app());
    }
    let ext = open_with_fs::common_extension(&paths);
    let default_id = ext
        .as_deref()
        .and_then(crate::state::default_open_with)
        .filter(|id| apps.iter().any(|a| &a.id == id));
    let selected_index = default_id
        .as_ref()
        .and_then(|id| apps.iter().position(|a| &a.id == id))
        .unwrap_or(0);
    m.open_with = Some(OpenWithReq {
        paths,
        apps,
        selected: selected_index,
        set_default: false,
        ext,
        default_id,
    });
    touch(m);
    Vec::new()
}

fn select_open_with_app(m: &mut Model, i: usize) -> Vec<Effect> {
    let Some(req) = m.open_with.as_mut() else {
        return Vec::new();
    };
    if i >= req.apps.len() {
        return Vec::new();
    }
    req.selected = i;
    touch(m);
    Vec::new()
}

fn set_open_with_default(m: &mut Model, on: bool) -> Vec<Effect> {
    let Some(req) = m.open_with.as_mut() else {
        return Vec::new();
    };
    if req.ext.is_none() {
        return Vec::new();
    }
    req.set_default = on;
    touch(m);
    Vec::new()
}

fn confirm_open_with(m: &mut Model) -> Vec<Effect> {
    let Some(req) = m.open_with.take() else {
        return Vec::new();
    };
    touch(m);
    let Some(app) = req.apps.get(req.selected).cloned() else {
        return Vec::new();
    };
    let mut fx = vec![Effect::LaunchOpenWith {
        paths: req.paths,
        app: app.clone(),
    }];
    if req.set_default {
        if let Some(ext) = req.ext {
            fx.push(Effect::SaveOpenWithDefault {
                ext,
                app_id: app.id,
            });
        }
    }
    fx
}

fn new_tab(m: &mut Model, path: Option<PathBuf>) -> Vec<Effect> {
    if m.tabs.len() >= 16 {
        return Vec::new();
    }
    let p = path.unwrap_or_else(|| m.tab().path.clone());
    let id = m.next_id;
    m.next_id += 1;
    let tab = Tab::new(id, p.clone());
    m.tabs.push(tab);
    m.active = m.tabs.len() - 1;
    m.address_text = p.to_string_lossy().into_owned();
    let mut fx = Vec::new();
    fill(m, &mut fx);
    touch(m);
    fx
}

fn close_tab(m: &mut Model, i: usize) -> Vec<Effect> {
    if m.tabs.len() <= 1 || i >= m.tabs.len() {
        return Vec::new();
    }
    let mut fx = Vec::new();
    stop_search(&m.tabs[i], &mut fx);
    m.tabs.remove(i);
    if i < m.active {
        m.active -= 1;
    } else if m.active >= m.tabs.len() {
        m.active = m.tabs.len() - 1;
    }
    m.address_text = m.tab().path.to_string_lossy().into_owned();
    touch(m);
    fx
}

fn close_other_tabs(m: &mut Model, i: usize) -> Vec<Effect> {
    if m.tabs.len() <= 1 || i >= m.tabs.len() {
        return Vec::new();
    }
    let mut fx = Vec::new();
    for (k, t) in m.tabs.iter().enumerate() {
        if k != i {
            stop_search(t, &mut fx);
        }
    }
    let keep = m.tabs.remove(i);
    m.tabs = vec![keep];
    m.active = 0;
    m.address_text = m.tab().path.to_string_lossy().into_owned();
    touch(m);
    fx
}

fn activate_tab(m: &mut Model, i: usize) -> Vec<Effect> {
    if i >= m.tabs.len() {
        return Vec::new();
    }
    m.active = i;
    m.address_text = m.tab().path.to_string_lossy().into_owned();
    m.address_edit = false;
    let p = m.tab().path.clone();
    reveal_tree(m, &p);
    touch(m);
    vec![Effect::SetAddressText(m.address_text.clone())]
}

fn move_tab(m: &mut Model, from: usize, to: usize) -> Vec<Effect> {
    if from >= m.tabs.len() || to >= m.tabs.len() || from == to {
        return Vec::new();
    }
    let old = m.active;
    let t = m.tabs.remove(from);
    m.tabs.insert(to, t);
    // 焦点跟着「自己那一页」走：拖别的标签页排序不该把活动页抢过去。
    m.active = if old == from {
        to
    } else {
        let shifted = if old > from { old - 1 } else { old };
        if shifted >= to { shifted + 1 } else { shifted }
    };
    touch(m);
    Vec::new()
}

// ══════════════════════════════ 列表怎么看 ══════════════════════════════

fn set_sort(m: &mut Model, key: SortKey) -> Vec<Effect> {
    let tab = m.tab_mut();
    tab.sort.asc = if tab.sort.key == key {
        !tab.sort.asc
    } else {
        true
    };
    tab.sort.key = key;
    rebuild(m)
}

fn set_view(m: &mut Model, mode: ViewMode) -> Vec<Effect> {
    if m.tab().view_mode == mode {
        return Vec::new();
    }
    m.tab_mut().view_mode = mode;
    touch(m);
    vec![Effect::SaveViewMode { mode }]
}

fn set_query(m: &mut Model, q: String) -> Vec<Effect> {
    let mut fx = Vec::new();
    {
        let tab = m.tab_mut();
        if tab.query == q {
            return Vec::new();
        }
        tab.query = q.clone();
        if q.is_empty() {
            stop_search(tab, &mut fx);
            tab.search = None;
        }
    }
    fx.extend(rebuild(m));
    fx
}

fn search_recursive(m: &mut Model, pattern: String) -> Vec<Effect> {
    let root = m.tab().path.clone();
    if is_virtual(&root) {
        return Vec::new();
    }
    let owner = m.tab().id;
    let show_hidden = m.show_hidden;
    let token = alloc(m);
    let tab = m.tab_mut();
    tab.search = Some(crate::state::SearchState {
        token,
        root: root.clone(),
        hits: Vec::new(),
        scanned: 0,
        done: false,
    });
    tab.query = pattern.clone();
    tab.selected.clear();
    rebuild_tab(tab);
    touch(m);
    vec![Effect::Search {
        token,
        owner,
        root,
        query: pattern,
        show_hidden,
    }]
}

fn toggle_hidden(m: &mut Model) -> Vec<Effect> {
    m.show_hidden = !m.show_hidden;
    reload(m)
}

// ══════════════════════════════ 选择与焦点 ══════════════════════════════

fn click_row(m: &mut Model, i: usize, ctrl: bool, shift: bool) -> Vec<Effect> {
    let Some(entry) = m.tab().row(i).cloned() else {
        return Vec::new();
    };
    let count = m.tab().row_count();
    let tab = m.tab_mut();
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
    touch(m);
    Vec::new()
}

fn select_only(m: &mut Model, p: PathBuf) -> Vec<Effect> {
    let tab = m.tab_mut();
    tab.selected.clear();
    tab.selected.insert(p.clone());
    tab.focus = Some(p.clone());
    tab.anchor = tab.index_of(&p);
    touch(m);
    Vec::new()
}

fn select_all(m: &mut Model, invert: bool) -> Vec<Effect> {
    let tab = m.tab();
    let paths: Vec<PathBuf> = (0..tab.row_count())
        .filter_map(|i| tab.row(i))
        .filter(|e| !invert || !tab.selected.contains(&e.path))
        .map(|e| e.path.clone())
        .collect();
    let anchor = tab
        .row(0)
        .map(|e| e.path.clone())
        .and_then(|p| tab.index_of(&p));
    let tab = m.tab_mut();
    tab.selected.clear();
    tab.selected.extend(paths);
    if !invert {
        tab.anchor = anchor;
    }
    touch(m);
    Vec::new()
}

fn marquee(m: &mut Model, paths: Vec<PathBuf>, add: bool) -> Vec<Effect> {
    let tab = m.tab_mut();
    if !add {
        tab.selected.clear();
    }
    for p in paths {
        tab.selected.insert(p);
    }
    tab.anchor = tab.selected.iter().next().and_then(|p| tab.index_of(p));
    touch(m);
    Vec::new()
}

fn move_focus(m: &mut Model, delta: i32, extend: bool, page: bool) -> Vec<Effect> {
    let step = delta * if page { 10 } else { 1 };
    let tab = m.tab_mut();
    let count = tab.row_count();
    if count == 0 {
        return Vec::new();
    }
    let cur = tab
        .focus
        .as_ref()
        .and_then(|p| tab.index_of(p))
        .unwrap_or(if step > 0 { 0 } else { count - 1 });
    let next = (cur as i32 + step).clamp(0, count as i32 - 1) as usize;
    let Some(entry) = tab.row(next).cloned() else {
        return Vec::new();
    };
    if extend {
        tab.selected.insert(entry.path.clone());
    } else {
        tab.selected.clear();
        tab.selected.insert(entry.path.clone());
        tab.anchor = Some(next);
    }
    tab.focus = Some(entry.path);
    touch(m);
    Vec::new()
}

fn type_ahead(m: &mut Model, ch: char) -> Vec<Effect> {
    let tab = m.tab_mut();
    let count = tab.row_count();
    if count == 0 {
        return Vec::new();
    }
    let start = tab
        .focus
        .as_ref()
        .and_then(|p| tab.index_of(p))
        .unwrap_or(0);
    let names: Vec<String> = (0..count)
        .filter_map(|i| tab.row(i).map(|e| e.name.clone()))
        .collect();
    let needle = ch.to_lowercase().to_string();
    for off in 1..=count {
        let i = (start + off) % count;
        if names[i].to_lowercase().starts_with(&needle) {
            if let Some(p) = tab.row(i).map(|e| e.path.clone()) {
                tab.selected.clear();
                tab.selected.insert(p.clone());
                tab.focus = Some(p);
                tab.anchor = Some(i);
            }
            break;
        }
    }
    touch(m);
    Vec::new()
}

// ══════════════════════════════ 文本编辑 ══════════════════════════════

fn begin_rename(m: &mut Model, row: usize) -> Vec<Effect> {
    // 空列表 / 行号失效时不能进入改名态：编辑框不会出现，焦点请求也没人消费，
    // 结果就是一个无法用 Esc 退出的假改名状态。
    let Some(entry) = m.tab().row(row).cloned() else {
        return Vec::new();
    };
    let name = entry.name.clone();
    m.tab_mut().renaming = Some(entry.path);
    touch(m);
    // 编辑框只在出现的那一帧抢一次焦点和全选，否则每次重组都会吞掉用户已输入的字符。
    vec![Effect::SetRenameText(name), Effect::FocusField(Field::Rename)]
}

fn commit_rename(m: &mut Model, path: PathBuf, new_name: String) -> Vec<Effect> {
    let mut fx = vec![Effect::BlurText];
    let old = {
        let tab = m.tab_mut();
        tab.renaming = None;
        tab.index_of(&path)
            .and_then(|row| tab.row(row).cloned())
            .and_then(|e| {
                if new_name.is_empty() || new_name == e.name {
                    return None;
                }
                Some((e.path, e.name, e.is_dir))
            })
    };
    touch(m);
    let Some((path, prev, is_dir)) = old else { return fx };
    // Win11 默认隐藏扩展名：编辑框全选后直接敲新名会连扩展名一起替掉，
    // 这里补回原来的后缀，避免改完变成「未知类型」。点文件和文件夹（project.v1）不补。
    let target = match prev.rsplit_once('.') {
        Some((_, ext)) if !is_dir && !prev.starts_with('.') && !new_name.contains('.') => {
            format!("{new_name}.{ext}")
        }
        _ => new_name,
    };
    if target == prev {
        return fx;
    }
    fx.push(Effect::Rename {
        from: path,
        name: target,
    });
    fx
}

fn begin_address(m: &mut Model) -> Vec<Effect> {
    let path = m.tab().path.to_string_lossy().into_owned();
    m.address_edit = true;
    m.address_text = path.clone();
    touch(m);
    vec![
        Effect::SetAddressText(path),
        Effect::FocusField(Field::Address),
    ]
}

fn end_address(m: &mut Model, apply: bool, text: String) -> Vec<Effect> {
    let mut fx = vec![Effect::BlurText];
    m.address_edit = false;
    if apply {
        match places::parse_address(&text) {
            Some(p) => {
                fx.extend(navigate(m, p));
                return fx;
            }
            None => {
                fx.extend(toast(m, "路径无法解析".into()));
                let shown = m.address_text.clone();
                fx.push(Effect::SetAddressText(shown));
                touch(m);
                return fx;
            }
        }
    }
    let shown = m.address_text.clone();
    touch(m);
    fx.push(Effect::SetAddressText(shown));
    fx
}

// ══════════════════════════════ 文件操作 ══════════════════════════════

fn copy_selection(m: &mut Model, cut: bool) -> Vec<Effect> {
    let paths = selected(m);
    if paths.is_empty() {
        return Vec::new();
    }
    let kind = if cut { ClipKind::Cut } else { ClipKind::Copy };
    let text = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\r\n");
    m.clip = Some((kind, paths));
    let word = if cut { "已剪切" } else { "已复制" };
    let mut fx = vec![Effect::WriteClipboard(text)];
    fx.extend(toast(m, word.into()));
    fx
}

/// 此电脑 / 回收站是虚拟页，不能作为粘贴、拖放和创建的目标；
/// 主页现在是真实目录，走普通路径即可。
fn writable_dest(path: &std::path::Path) -> Option<PathBuf> {
    if is_virtual(path) || is_trash(path) {
        return None;
    }
    Some(path.to_path_buf())
}

fn paste(m: &mut Model) -> Vec<Effect> {
    let Some((kind, items)) = m.clip.clone() else {
        return Vec::new();
    };
    let tab = m.tab();
    if tab.search.is_some() || m.conflict.is_some() || m.progress.is_some() {
        return Vec::new();
    }
    let Some(dest) = writable_dest(&tab.path) else {
        return Vec::new();
    };
    if !dest.is_dir() {
        return Vec::new();
    }
    // 和拖放一致：剪贴板里失效的源、虚拟项和「把源粘进自己子树」都要挡掉。
    let items: Vec<PathBuf> = items
        .into_iter()
        .filter(|p| !is_virtual(p) && !is_trash(p) && p.exists() && *p != dest && !dest.starts_with(p))
        .collect();
    if items.is_empty() {
        return Vec::new();
    }
    vec![Effect::CheckConflicts(PendingOp { kind, items, dest })]
}

/// 视图内拖放：目标必须是真实文件夹，且不能是源目录本身或它的子孙。
fn drop_items(m: &mut Model, kind: ClipKind, items: Vec<PathBuf>, dest: PathBuf) -> Vec<Effect> {
    if m.tab().search.is_some() || m.conflict.is_some() || m.progress.is_some() {
        return Vec::new();
    }
    let Some(dest) = writable_dest(&dest) else {
        return Vec::new();
    };
    if !dest.is_dir() {
        return Vec::new();
    }
    let items: Vec<PathBuf> = items
        .into_iter()
        .filter(|p| {
            !is_virtual(p) && !is_trash(p) && p.exists() && *p != dest && !dest.starts_with(p)
        })
        .collect();
    if items.is_empty() {
        return Vec::new();
    }
    vec![Effect::CheckConflicts(PendingOp { kind, items, dest })]
}

fn conflicts_checked(
    m: &mut Model,
    op: PendingOp,
    conflicts: Vec<(PathBuf, PathBuf)>,
) -> Vec<Effect> {
    if m.conflict.is_some() || m.progress.is_some() {
        return Vec::new();
    }
    if conflicts.is_empty() {
        return transfer(m, op, ConflictPolicy::KeepBoth);
    }
    m.conflict = Some(ConflictReq {
        items: conflicts,
        op,
    });
    touch(m);
    Vec::new()
}

/// 起一次后台传输，进度条靠 `id` 对应回来。
fn transfer(m: &mut Model, op: PendingOp, policy: ConflictPolicy) -> Vec<Effect> {
    if m.conflict.is_some() || m.progress.is_some() {
        return Vec::new();
    }
    let id = alloc(m);
    m.conflict = None;
    m.progress = Some(Progress {
        id,
        kind: op.kind,
        done: 0,
        total: 0,
        current: String::new(),
        paused: false,
        started_ms: crate::fs::format::now_ms(),
    });
    touch(m);
    vec![Effect::Transfer {
        id,
        kind: op.kind,
        items: op.items,
        dest: op.dest,
        policy,
    }]
}

fn resolve_conflict(m: &mut Model, policy: ConflictPolicy) -> Vec<Effect> {
    match m.conflict.take() {
        Some(c) => transfer(m, c.op, policy),
        None => Vec::new(),
    }
}

fn delete(m: &mut Model, permanent: bool) -> Vec<Effect> {
    let paths = selected(m);
    if paths.is_empty() {
        return Vec::new();
    }
    if permanent || is_trash(&m.tab().path) || !ops::has_recycle_bin() {
        // 永久删除不可撤销，先确认；回收站里的项再删就是永久删除。
        m.purge = Some(paths);
        m.quick_look = None;
        touch(m);
        return Vec::new();
    }
    vec![Effect::DeleteToBin { paths }]
}

fn create(m: &mut Model, name: &str, is_dir: bool, rename_after: bool) -> Vec<Effect> {
    let Some(dir) = writable_dest(&m.tab().path) else {
        return Vec::new();
    };
    vec![Effect::Create {
        dir,
        name: name.to_string(),
        is_dir,
        rename_after,
    }]
}

fn renamed(m: &mut Model, from: PathBuf, result: Result<PathBuf, String>) -> Vec<Effect> {
    match result {
        Ok(to) => {
            m.undo.push(UndoStep::Renames(vec![(from, to)]));
            m.redo.clear();
            reload(m)
        }
        Err(e) => toast(m, format!("重命名失败：{e}")),
    }
}

fn created(
    m: &mut Model,
    result: Result<PathBuf, String>,
    is_dir: bool,
    rename_after: bool,
) -> Vec<Effect> {
    match result {
        Ok(p) => {
            m.undo.push(UndoStep::Creates(vec![(p.clone(), is_dir)]));
            m.redo.clear();
            let fx = reload(m);
            if rename_after {
                // 新条目要等后台扫描回来才进列表，这里只登记，由 ScanChunk 开启行内重命名。
                let tab = m.tab_mut();
                tab.pending_rename = Some(p.clone());
                tab.focus = Some(p);
                touch(m);
            }
            fx
        }
        Err(e) => toast(m, format!("新建失败：{e}")),
    }
}

fn deleted(
    m: &mut Model,
    result: Result<usize, String>,
    count: usize,
    to_bin: bool,
) -> Vec<Effect> {
    match result {
        Ok(done) => {
            let text = if to_bin {
                format!("已删除 {done} 项")
            } else {
                format!("已永久删除 {done}/{count} 项")
            };
            let mut fx = toast(m, text);
            fx.extend(reload(m));
            fx
        }
        Err(e) => toast(m, format!("删除失败：{e}")),
    }
}

fn transfer_finished(
    m: &mut Model,
    id: u64,
    ok: usize,
    errors: Vec<String>,
    records: Vec<ops::TransferRecord>,
    cancelled: bool,
) -> Vec<Effect> {
    let Some(progress) = m.progress.as_ref().filter(|p| p.id == id).cloned() else {
        return Vec::new();
    };
    // 小文件可能在一帧内传完；先把进度框留住，到点再把同一条回执重新送进门。
    // 用户主动中止时不等待：中止就是「立刻关掉进度框」。
    let elapsed_ms = crate::fs::format::now_ms().saturating_sub(progress.started_ms);
    if !cancelled && elapsed_ms < MIN_PROGRESS_VISIBLE_MS {
        let delay_ms = (MIN_PROGRESS_VISIBLE_MS - elapsed_ms).max(0) as u64;
        let deferred = Intent::TransferFinished {
            id,
            ok,
            errors,
            records,
            cancelled,
        };
        return vec![Effect::DeferTransferFinished {
            intent: Box::new(deferred),
            delay_ms,
        }];
    }
    let cut_done = progress.kind == ClipKind::Cut && ok > 0 && errors.is_empty() && !cancelled;
    let step = UndoStep::from_records(&records);
    m.progress = None;
    if cut_done {
        m.clip = None;
    } else if progress.kind == ClipKind::Cut && !cancelled && !records.is_empty() {
        // 部分成功：成功移动的源已经不在原处，必须从剪贴板剔除，只留下待重试项。
        let moved: HashSet<PathBuf> = records.iter().map(|r| r.src.clone()).collect();
        if let Some((_, items)) = m.clip.as_mut() {
            items.retain(|p| !moved.contains(p));
            if items.is_empty() {
                m.clip = None;
            }
        }
    }
    let retry = if progress.kind == ClipKind::Cut && !cancelled {
        m.clip.as_ref().map(|(_, items)| items.len()).unwrap_or(0)
    } else {
        0
    };
    let text = if cancelled {
        t("已取消复制/移动，已完成的项保留")
    } else if errors.is_empty() {
        format!("完成 {ok} 项")
    } else if retry > 0 {
        format!("完成 {ok} 项，{retry} 项待重试：{}", errors[0])
    } else {
        format!("完成 {ok} 项，{} 项失败：{}", errors.len(), errors[0])
    };
    // 取消是一次不完整的传输：源没动、目标可能只有部分落地，不进撤销栈。
    if !cancelled {
        if let Some(step) = step {
            m.undo.push(step);
            m.redo.clear();
        }
    }
    let mut fx = toast(m, text);
    fx.extend(reload(m));
    fx
}

fn step(m: &mut Model, forward: bool) -> Vec<Effect> {
    if m.conflict.is_some() || m.progress.is_some() || m.applying_step {
        return Vec::new();
    }
    let stack = if forward { &mut m.redo } else { &mut m.undo };
    let Some(other) = stack.pop() else {
        return toast(
            m,
            format!("没有可{}的操作", if forward { "重做" } else { "撤销" }),
        );
    };
    let clone = other.clone();
    let push_to = if forward { &mut m.undo } else { &mut m.redo };
    push_to.push(other);
    m.applying_step = true;
    touch(m);
    vec![Effect::ApplyStep {
        step: clone,
        forward,
    }]
}

fn step_applied(m: &mut Model, result: Result<usize, String>, forward: bool) -> Vec<Effect> {
    // 同一时刻只有一个 ApplyStep；回执到达后立刻放行下一次撤销/重做。
    m.applying_step = false;
    touch(m);
    let word = if forward { "重做" } else { "撤销" };
    match result {
        Ok(n) => {
            let mut fx = toast(m, format!("已{word}（{n} 项）"));
            fx.extend(reload(m));
            fx
        }
        Err(e) => {
            // step() 执行前就把步挪到了对侧栈；失败必须挪回原栈，否则后续撤销会跳过它。
            let (from, to) = if forward { (&mut m.undo, &mut m.redo) } else { (&mut m.redo, &mut m.undo) };
            if let Some(step) = from.pop() {
                to.push(step);
            }
            toast(m, format!("{word}失败：{e}"))
        }
    }
}

fn show_props(m: &mut Model, path: Option<PathBuf>) -> Vec<Effect> {
    let tab = m.tab();
    let target = path
        .or_else(|| tab.focus.clone())
        .or_else(|| tab.selected.iter().next().cloned())
        .unwrap_or_else(|| tab.path.clone());
    m.props = Some(target);
    touch(m);
    Vec::new()
}

fn quick_look(m: &mut Model) -> Vec<Effect> {
    if m.quick_look.is_some() {
        m.quick_look = None;
        touch(m);
        return Vec::new();
    }
    let tab = m.tab();
    let path = tab
        .focus
        .clone()
        .or_else(|| tab.selected.iter().next().cloned())
        .or_else(|| tab.row(0).map(|e| e.path.clone()));
    m.quick_look = path.filter(|p| p.exists());
    touch(m);
    Vec::new()
}

fn compute_size(m: &mut Model, mut paths: Vec<PathBuf>) -> Vec<Effect> {
    if paths.is_empty() {
        paths = selected(m);
    }
    if paths.is_empty() {
        return Vec::new();
    }
    let mut fx = toast(m, "正在计算大小…".into());
    fx.extend(paths.into_iter().map(Effect::DirSize));
    fx
}

fn answer_purge(m: &mut Model, yes: bool) -> Vec<Effect> {
    let paths = m.purge.take();
    touch(m);
    match (yes, paths) {
        (true, Some(paths)) => vec![Effect::DeleteForever { paths }],
        _ => Vec::new(),
    }
}

/// Esc 逐层退出：浮层 → 地址栏编辑 → 搜索词。
fn escape(m: &mut Model) -> Vec<Effect> {
    if m.tab().renaming.is_some() {
        m.tab_mut().renaming = None;
        touch(m);
        return vec![Effect::BlurText];
    }
    // 一次只退一层；dialogs::layer() 也是按这个优先级决定显示哪一层。
    if m.quick_look.is_some() {
        m.quick_look = None;
        touch(m);
        return Vec::new();
    }
    if m.props.is_some() {
        m.props = None;
        touch(m);
        return Vec::new();
    }
    if m.open_with.is_some() {
        m.open_with = None;
        touch(m);
        return Vec::new();
    }
    if m.conflict.is_some() {
        m.conflict = None;
        touch(m);
        return Vec::new();
    }
    if m.purge.is_some() {
        m.purge = None;
        touch(m);
        return Vec::new();
    }
    if m.address_edit {
        m.address_edit = false;
        touch(m);
        return vec![Effect::BlurText];
    }
    let mut fx = Vec::new();
    {
        let tab = m.tab_mut();
        if tab.query.is_empty() && tab.search.is_none() {
            return Vec::new();
        }
        if let Some(s) = tab.search.take() {
            if !s.done {
                fx.push(Effect::CancelSearch {
                    token: s.token,
                    owner: tab.id,
                });
            }
        }
        tab.query.clear();
        rebuild_tab(tab);
    }
    touch(m);
    // 搜索框聚焦时 Esc 清完搜索必须失焦，否则键盘导航/type-ahead 会被输入框吞掉。
    fx.push(Effect::BlurText);
    fx
}

// ══════════════════════════════ 后台与帧泵 ══════════════════════════════

fn scan_chunk(
    m: &mut Model,
    token: u64,
    path: PathBuf,
    entries: Vec<FsEntry>,
    done: bool,
    error: Option<String>,
) -> Vec<Effect> {
    let mut fx = Vec::new();
    let mut touched = false;
    for tab in &mut m.tabs {
        if tab.token != token || tab.path != path {
            continue;
        }
        tab.entries.extend(entries.iter().cloned());
        rebuild_tab(tab);
        if let Some(p) = tab.pending_rename.clone() {
            if let Some(i) = tab.index_of(&p) {
                let name = tab.row(i).map(|e| e.name.clone());
                tab.renaming = Some(p);
                tab.pending_rename = None;
                fx.push(Effect::FocusField(Field::Rename));
                if let Some(n) = name {
                    fx.push(Effect::SetRenameText(n));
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
    if touched {
        touch(m);
    }
    fx
}

fn frame_tick(m: &mut Model) -> Vec<Effect> {
    let mut fx = vec![Effect::DetectViewport];
    let busy = {
        let tab = m.tab();
        tab.loading || tab.search.as_ref().is_some_and(|s| !s.done) || m.progress.is_some()
    };
    if busy {
        fx.push(Effect::WakeFrames);
    }
    // 非编辑态：地址栏文本以模型为准，导航后把路径回填到输入框。
    if !m.address_edit {
        fx.push(Effect::SetAddressText(m.address_text.clone()));
    }
    fx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_model() -> Model {
        let mut m = Model::new();
        let tab = m.tab_mut();
        tab.entries.clear();
        tab.view.clear();
        tab.renaming = None;
        m
    }

    #[test]
    fn begin_rename_ignores_missing_row() {
        let mut m = empty_model();
        assert!(begin_rename(&mut m, 0).is_empty());
        assert_eq!(m.tab().renaming, None);
    }

    #[test]
    fn transfer_progress_never_goes_backwards() {
        let mut m = empty_model();
        m.progress = Some(Progress {
            id: 9,
            kind: ClipKind::Copy,
            done: 100,
            total: 200,
            current: "a.bin".into(),
            paused: false,
            started_ms: 0,
        });
        // 并发 worker 的旧消息后到时，进度不能倒退。
        reduce(
            &mut m,
            Intent::TransferProgress {
                id: 9,
                done: 60,
                total: 200,
                current: "b.bin".into(),
            },
        );
        assert_eq!(m.progress.as_ref().unwrap().done, 100);
        reduce(
            &mut m,
            Intent::TransferProgress {
                id: 9,
                done: 150,
                total: 200,
                current: "c.bin".into(),
            },
        );
        assert_eq!(m.progress.as_ref().unwrap().done, 150);
    }

    #[test]
    fn focus_scroll_flag_follows_intent_source() {
        let mut m = empty_model();
        // 鼠标点选/框选不该触发自动滚动。
        reduce(
            &mut m,
            Intent::ClickRow {
                row: 0,
                ctrl: false,
                shift: false,
            },
        );
        assert!(!m.focus_scroll);
        reduce(
            &mut m,
            Intent::Marquee {
                paths: Vec::new(),
                add: false,
            },
        );
        assert!(!m.focus_scroll);
        // 键盘导航才要把焦点行滚进视口。
        reduce(
            &mut m,
            Intent::MoveFocus {
                delta: 1,
                extend: false,
                page: false,
            },
        );
        assert!(m.focus_scroll);
        reduce(&mut m, Intent::JumpFocus(0));
        assert!(m.focus_scroll);
        reduce(&mut m, Intent::ClearSelection);
        assert!(!m.focus_scroll);
    }

    #[test]
    fn escape_closes_one_layer_at_a_time() {
        let mut m = empty_model();
        m.props = Some(PathBuf::from("/tmp/a.txt"));
        m.purge = Some(vec![PathBuf::from("/tmp/b.txt")]);

        assert!(escape(&mut m).is_empty());
        assert!(m.props.is_none());
        assert!(m.purge.is_some());

        assert!(escape(&mut m).is_empty());
        assert!(m.purge.is_none());
    }

    #[test]
    fn escape_clears_stale_renaming() {
        let mut m = empty_model();
        m.tab_mut().renaming = Some(PathBuf::from("/tmp/stale.txt"));
        let fx = escape(&mut m);
        assert_eq!(m.tab().renaming, None);
        assert!(matches!(fx.as_slice(), [Effect::BlurText]));
    }

    #[test]
    fn closing_tab_left_of_active_keeps_same_tab() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let mut m = Model::new();
        while m.tabs.len() < 4 {
            new_tab(&mut m, None);
        }
        m.tabs[2].path = PathBuf::from("/c");
        m.active = 2;

        close_tab(&mut m, 0);
        assert_eq!(m.active, 1);
        assert_eq!(m.tab().path, PathBuf::from("/c"));

        close_tab(&mut m, 2);
        assert_eq!(m.active, 1);
        assert_eq!(m.tab().path, PathBuf::from("/c"));
    }

    #[test]
    fn search_hits_follow_sort_and_filter() {
        let mut m = empty_model();
        m.tab_mut().path = PathBuf::from("/tmp/search-root");
        let fx = search_recursive(&mut m, String::new());
        let token = match fx.as_slice() {
            [Effect::Search { token, .. }] => *token,
            _ => panic!("expected one search effect"),
        };
        let a = FsEntry::virtual_dir("a", PathBuf::from("/tmp/search-root/a"), "文件夹");
        let b = FsEntry::virtual_dir("b", PathBuf::from("/tmp/search-root/b"), "文件夹");
        reduce(
            &mut m,
            Intent::SearchHits {
                token,
                hits: vec![b.clone(), a.clone()],
                done: true,
                scanned: 2,
            },
        );
        assert_eq!(m.tab().row_count(), 2);
        assert_eq!(m.tab().row(0).unwrap().name, "a");

        m.tab_mut().sort.asc = false;
        rebuild_tab(m.tab_mut());
        assert_eq!(m.tab().row(0).unwrap().name, "b");
    }

    #[test]
    fn rename_folder_keeps_dotted_name_without_extension() {
        let mut m = empty_model();
        let tab = m.tab_mut();
        tab.entries.push(FsEntry::virtual_dir(
            "project.v1",
            PathBuf::from("/tmp/project.v1"),
            "文件夹",
        ));
        tab.view.push(0);

        let fx = commit_rename(&mut m, PathBuf::from("/tmp/project.v1"), "app".into());
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Rename { name, .. } if name == "app"
        )));
    }

    #[test]
    fn drop_items_rejects_source_subtree_and_keeps_kind() {
        use std::fs;
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("filemgr-drop-{stamp}"));
        let source_dir = root.join("source");
        let nested = source_dir.join("nested");
        let dest = root.join("dest");
        let file = root.join("a.txt");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(&file, b"x").unwrap();

        let mut m = empty_model();
        let fx = reduce(
            &mut m,
            Intent::DropItems {
                kind: ClipKind::Cut,
                items: vec![source_dir.clone()],
                dest: nested.clone(),
            },
        );
        assert!(fx.is_empty());

        let fx = reduce(
            &mut m,
            Intent::DropItems {
                kind: ClipKind::Cut,
                items: vec![file.clone()],
                dest: dest.clone(),
            },
        );
        assert!(matches!(
            fx.as_slice(),
            [Effect::CheckConflicts(op)]
                if op.kind == ClipKind::Cut && op.items == vec![file.clone()] && op.dest == dest
        ));

        let fx = reduce(
            &mut m,
            Intent::DropItems {
                kind: ClipKind::Copy,
                items: vec![file.clone()],
                dest: dest.clone(),
            },
        );
        assert!(matches!(
            fx.as_slice(),
            [Effect::CheckConflicts(op)] if op.kind == ClipKind::Copy
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn paste_is_refused_while_busy_or_on_virtual_trash() {
        let mut m = empty_model();
        m.clip = Some((ClipKind::Copy, vec![PathBuf::from("/tmp/a.txt")]));
        m.progress = Some(Progress {
            id: 1,
            kind: ClipKind::Copy,
            done: 0,
            total: 0,
            current: String::new(),
            paused: false,
            started_ms: 0,
        });
        assert!(paste(&mut m).is_empty());

        m.progress = None;
        m.tab_mut().path = PathBuf::from(places::TRASH_VIRTUAL);
        assert!(paste(&mut m).is_empty());
    }

    #[test]
    fn home_page_is_real_directory_and_accepts_paste() {
        let home = places::home_path();
        if places::is_virtual(&home) || !home.is_dir() {
            return;
        }
        let src = std::env::temp_dir().join(format!(
            "filemgr-home-paste-src-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::write(&src, b"x").unwrap();
        let mut m = empty_model();
        m.clip = Some((ClipKind::Copy, vec![src.clone()]));
        m.tab_mut().path = home.clone();
        assert!(!crate::state::is_virtual(&m.tab().path));
        assert_eq!(writable_dest(&m.tab().path), Some(home.clone()));

        let effects = paste(&mut m);
        assert!(matches!(
            effects.as_slice(),
            [Effect::CheckConflicts(op)] if op.dest == home
        ));

        // 其它虚拟页仍不能写入。
        m.tab_mut().path = PathBuf::from(places::TRASH_VIRTUAL);
        assert!(paste(&mut m).is_empty());
        let _ = std::fs::remove_file(&src);
    }

    #[test]
    fn paste_rejects_destination_inside_source() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "filemgr-reducer-paste-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let src = root.join("src");
        let dest = src.join("child");
        std::fs::create_dir_all(&dest).unwrap();

        let mut m = empty_model();
        m.clip = Some((ClipKind::Cut, vec![src.clone()]));
        m.tab_mut().path = dest;
        assert!(reduce(&mut m, Intent::Paste).is_empty(), "不能把目录粘进自己的子树");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fast_transfer_keeps_progress_dialog_visible_briefly() {
        let mut m = empty_model();
        m.progress = Some(Progress {
            id: 7,
            kind: ClipKind::Copy,
            done: 1,
            total: 1,
            current: "a.txt".into(),
            paused: false,
            started_ms: crate::fs::format::now_ms(),
        });
        let fx = reduce(
            &mut m,
            Intent::TransferFinished {
                id: 7,
                ok: 1,
                errors: Vec::new(),
                records: Vec::new(),
                cancelled: false,
            },
        );
        assert!(
            matches!(fx.as_slice(), [Effect::DeferTransferFinished { delay_ms, .. }] if *delay_ms > 0),
            "一帧内完成的传输应延迟收口，让进度框可见: {fx:?}"
        );
        assert!(m.progress.is_some(), "延迟期间进度模态框应保持打开");

        m.progress.as_mut().unwrap().started_ms =
            crate::fs::format::now_ms() - MIN_PROGRESS_VISIBLE_MS - 1;
        let fx = reduce(
            &mut m,
            Intent::TransferFinished {
                id: 7,
                ok: 1,
                errors: Vec::new(),
                records: Vec::new(),
                cancelled: false,
            },
        );
        assert!(!fx.iter().any(|e| matches!(e, Effect::DeferTransferFinished { .. })));
        assert!(m.progress.is_none());
    }

    #[test]
    fn partial_cut_keeps_only_failed_items_in_clipboard() {
        let mut m = empty_model();
        let a = PathBuf::from("/tmp/filemgr-cut-a.txt");
        let b = PathBuf::from("/tmp/filemgr-cut-b.txt");
        m.clip = Some((ClipKind::Cut, vec![a.clone(), b.clone()]));
        m.progress = Some(Progress {
            id: 42,
            kind: ClipKind::Cut,
            done: 0,
            total: 0,
            current: String::new(),
            paused: false,
            started_ms: 0,
        });
        let records = vec![ops::TransferRecord {
            src: a,
            dst: PathBuf::from("/tmp/dst/filemgr-cut-a.txt"),
            backup: None,
            moved: true,
        }];
        reduce(
            &mut m,
            Intent::TransferFinished {
                id: 42,
                ok: 1,
                errors: vec!["boom".into()],
                records,
                cancelled: false,
            },
        );
        assert_eq!(
            m.clip,
            Some((ClipKind::Cut, vec![PathBuf::from("/tmp/filemgr-cut-b.txt")]))
        );
    }

    #[test]
    fn toggle_set_default_keeps_open_with_dialog() {
        let mut m = empty_model();
        m.open_with = Some(OpenWithReq {
            paths: vec![PathBuf::from("/tmp/a.txt")],
            apps: vec![crate::fs::open_with::system_app()],
            selected: 0,
            set_default: false,
            ext: Some("txt".into()),
            default_id: None,
        });

        let fx = reduce(&mut m, Intent::SetOpenWithDefault(true));
        assert!(fx.is_empty(), "勾选不应触发打开或关闭对话框");
        let req = m.open_with.as_ref().expect("对话框应保持打开");
        assert!(req.set_default);

        reduce(&mut m, Intent::SetOpenWithDefault(false));
        assert!(!m.open_with.as_ref().unwrap().set_default);
        assert!(m.open_with.is_some());
    }

    #[test]
    fn cut_paste_success_clears_clipboard() {
        let mut m = empty_model();
        m.clip = Some((ClipKind::Cut, vec![PathBuf::from("/tmp/src.txt")]));
        m.progress = Some(Progress {
            id: 7,
            kind: ClipKind::Cut,
            done: 0,
            total: 0,
            current: String::new(),
            paused: false,
            started_ms: 0,
        });
        let fx = transfer_finished(
            &mut m,
            7,
            1,
            Vec::new(),
            vec![ops::TransferRecord {
                src: PathBuf::from("/tmp/src.txt"),
                dst: PathBuf::from("/tmp/dst.txt"),
                backup: None,
                moved: true,
            }],
            false,
        );
        assert!(m.clip.is_none());
        assert!(!fx.is_empty());
    }

    #[test]
    fn cancelled_transfer_keeps_clip_and_skips_undo() {
        let mut m = empty_model();
        m.clip = Some((ClipKind::Cut, vec![PathBuf::from("/tmp/src.txt")]));
        m.progress = Some(Progress {
            id: 11,
            kind: ClipKind::Cut,
            done: 10,
            total: 100,
            current: "src.txt".into(),
            paused: false,
            started_ms: 0,
        });
        let fx = transfer_finished(
            &mut m,
            11,
            1,
            Vec::new(),
            vec![ops::TransferRecord {
                src: PathBuf::from("/tmp/src.txt"),
                dst: PathBuf::from("/tmp/dst.txt"),
                backup: None,
                moved: false,
            }],
            true,
        );
        // 取消时源没动，剪贴板保留，也不产生撤销步。
        assert!(m.clip.is_some());
        assert!(m.undo.is_empty());
        assert!(m.progress.is_none());
        assert!(!fx.is_empty());
    }

    #[test]
    fn cancel_transfer_only_targets_running_op() {
        let mut m = empty_model();
        assert!(reduce(&mut m, Intent::CancelTransfer { id: 3 }).is_empty());
        m.progress = Some(Progress {
            id: 3,
            kind: ClipKind::Copy,
            done: 0,
            total: 0,
            current: String::new(),
            paused: false,
            started_ms: 0,
        });
        let fx = reduce(&mut m, Intent::CancelTransfer { id: 3 });
        assert!(matches!(fx.as_slice(), [Effect::CancelTransfer { id: 3 }]));
        assert!(reduce(&mut m, Intent::CancelTransfer { id: 4 }).is_empty());
    }

    #[test]
    fn undo_is_serialized_until_step_applied() {
        let mut m = empty_model();
        m.undo.push(UndoStep::Creates(Vec::new()));
        m.undo.push(UndoStep::Creates(Vec::new()));

        let fx = reduce(&mut m, Intent::Undo);
        assert!(matches!(fx.as_slice(), [Effect::ApplyStep { forward: false, .. }]));
        assert!(m.applying_step);
        assert!(reduce(&mut m, Intent::Undo).is_empty(), "回执前不能再跑一个撤销");

        reduce(&mut m, Intent::StepApplied {
            result: Ok(1),
            forward: false,
        });
        assert!(!m.applying_step);
        let fx = reduce(&mut m, Intent::Undo);
        assert!(matches!(fx.as_slice(), [Effect::ApplyStep { forward: false, .. }]));
    }

    #[test]
    fn pause_resume_transfer_only_targets_running_op() {
        let mut m = empty_model();
        assert!(reduce(&mut m, Intent::PauseTransfer { id: 3 }).is_empty());
        m.progress = Some(Progress {
            id: 3,
            kind: ClipKind::Copy,
            done: 0,
            total: 0,
            current: String::new(),
            paused: false,
            started_ms: 0,
        });

        let fx = reduce(&mut m, Intent::PauseTransfer { id: 3 });
        assert!(matches!(fx.as_slice(), [Effect::PauseTransfer { id: 3 }]));
        assert!(m.progress.as_ref().unwrap().paused);
        assert!(reduce(&mut m, Intent::PauseTransfer { id: 3 }).is_empty());

        let fx = reduce(&mut m, Intent::ResumeTransfer { id: 3 });
        assert!(matches!(fx.as_slice(), [Effect::ResumeTransfer { id: 3 }]));
        assert!(!m.progress.as_ref().unwrap().paused);
        assert!(reduce(&mut m, Intent::ResumeTransfer { id: 3 }).is_empty());
        assert!(reduce(&mut m, Intent::PauseTransfer { id: 4 }).is_empty());
    }

    #[test]
    fn escape_clears_search_and_blurs_field() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let mut m = empty_model();
        m.tab_mut().query = "report".into();
        let fx = escape(&mut m);
        assert!(m.tab().query.is_empty());
        assert!(matches!(fx.as_slice(), [Effect::BlurText]));
    }

    #[test]
    fn rename_commit_follows_path_after_reorder() {
        let mut m = empty_model();
        let tab = m.tab_mut();
        tab.entries.push(FsEntry::virtual_dir(
            "a",
            PathBuf::from("/tmp/a"),
            "文件夹",
        ));
        tab.entries.push(FsEntry::virtual_dir(
            "b",
            PathBuf::from("/tmp/b"),
            "文件夹",
        ));
        tab.view = vec![0, 1];
        assert!(!begin_rename(&mut m, 0).is_empty());
        assert_eq!(m.tab().renaming, Some(PathBuf::from("/tmp/a")));

        // 模拟后台扫描后排序变化：行 0 变成 b，但改名目标仍是 a。
        m.tab_mut().view = vec![1, 0];
        let fx = commit_rename(&mut m, PathBuf::from("/tmp/a"), "renamed".into());
        assert!(fx.iter().any(|e| matches!(
            e,
            Effect::Rename { from, name } if from == &PathBuf::from("/tmp/a") && name == "renamed"
        )));
    }

    #[test]
    fn home_tree_expands_and_collapses() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let mut m = empty_model();
        let home = places::home_path();

        reduce(&mut m, Intent::ToggleTree(home.clone()));
        assert!(m.tab().tree_expanded.contains(&home));

        reduce(&mut m, Intent::ToggleTree(home.clone()));
        assert!(!m.tab().tree_expanded.contains(&home));
    }
}
