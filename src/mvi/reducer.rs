//! 归约：应用里唯一会改状态的地方。
//!
//! 每个分支只做两件事——改 `Model` 的字段、返回要交给世界的 `Effect`。这里没有文件系统
//! 调用、没有窗口 API、没有 `compose::` 运行时接口（`places::has_recycle_bin` 这类只是编译期
//! 常量判断，不算），所以任何一条状态变化都能在本地推理出来。
//!
//! 改了状态的分支必须调用 `touch()`：`store` 靠 `Model::stamp` 决定要不要让视图重组。
//! 忘记 touch 的症状是「点了没反应」，多余的 touch 只是多重组一帧。

use std::path::{Path, PathBuf};

use crate::fs::entry::{FsEntry, SortKey, matches_query, sort_indices};
use crate::fs::open_with::{self as open_with_fs, OpenWithApp};
use crate::fs::ops::{self, ConflictPolicy, UndoStep};
use crate::fs::places;
use crate::state::{
    ClipKind, ConflictReq, Field, Model, OpenWithReq, Progress, Tab, ViewMode, is_home, is_this_pc,
    is_trash, is_virtual,
};

use super::intent::PendingOp;
use super::{Effect, Intent};

/// 唯一入口：改模型，返回效果。
pub fn reduce(m: &mut Model, intent: Intent) -> Vec<Effect> {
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
        Intent::CommitRename { row, name } => commit_rename(m, row, name),
        Intent::CancelRename => {
            m.tab_mut().renaming = None;
            touch(m);
            vec![Effect::BlurText]
        }
        Intent::BeginAddress => begin_address(m),
        Intent::EndAddress { apply, text } => end_address(m, apply, text),
        Intent::CopySelection { cut } => copy_selection(m, cut),
        Intent::Paste => paste(m),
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
                if let Some(s) = tab.search.as_mut() {
                    if s.token == token {
                        s.hits.extend(hits.iter().cloned());
                        s.scanned = scanned;
                        s.done = done;
                        touched = true;
                    }
                }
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
                    p.done = done;
                    p.total = total;
                    p.current = current;
                    touch(m);
                }
                _ => return Vec::new(),
            }
            Vec::new()
        }
        Intent::TransferFinished { id, ok, errors } => transfer_finished(m, id, ok, errors),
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

/// 按当前 query / 筛选器 / 排序重建可见行（递归搜索结果不受影响）。
fn rebuild_tab(tab: &mut Tab) {
    if tab.search.is_some() {
        return;
    }
    let q = tab.query.clone();
    let cat = tab.category;
    let mut idx: Vec<usize> = (0..tab.entries.len())
        .filter(|&i| {
            (q.is_empty() || matches_query(&tab.entries[i], &q)) && cat.accepts(&tab.entries[i])
        })
        .collect();
    sort_indices(&mut idx, &tab.entries, tab.sort);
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
    if vpath == places::HOME_VIRTUAL || vpath == places::TRASH_VIRTUAL {
        let show_hidden = m.show_hidden;
        let tab = m.tab_mut();
        tab.entries = if vpath == places::TRASH_VIRTUAL {
            places::trash_entries()
        } else {
            places::home_entries(show_hidden)
        };
        // 与真实目录一致：走 rebuild_tab 应用排序与查询 / 分类过滤。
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
            fx.push(Effect::CancelSearch { token: s.token });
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
/// 好让当前项一进来就可见。主页是虚拟页，不参与。
fn reveal_tree(m: &mut Model, path: &Path) {
    if is_home(path) {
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
    if is_home(&cur) || is_this_pc(&cur) {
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
    if m.active >= m.tabs.len() {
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
    touch(m);
    vec![Effect::Search {
        token,
        root,
        query: pattern,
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
    let Some(name) = m.tab().row(row).map(|e| e.name.clone()) else {
        return Vec::new();
    };
    m.tab_mut().renaming = Some(row);
    touch(m);
    // 编辑框只在出现的那一帧抢一次焦点和全选，否则每次重组都会吞掉用户已输入的字符。
    vec![Effect::SetRenameText(name), Effect::FocusField(Field::Rename)]
}

fn commit_rename(m: &mut Model, row: usize, new_name: String) -> Vec<Effect> {
    let mut fx = vec![Effect::BlurText];
    let old = {
        let tab = m.tab_mut();
        tab.renaming = None;
        tab.row(row).cloned().and_then(|e| {
            if new_name.is_empty() || new_name == e.name {
                return None;
            }
            Some((e.path, e.name))
        })
    };
    touch(m);
    let Some((path, prev)) = old else { return fx };
    // Win11 默认隐藏扩展名：编辑框全选后直接敲新名会连扩展名一起替掉，
    // 这里补回原来的后缀，避免改完变成「未知类型」。点文件（.gitignore）不补。
    let target = match prev.rsplit_once('.') {
        Some((_, ext)) if !prev.starts_with('.') && !new_name.contains('.') => {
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

fn paste(m: &mut Model) -> Vec<Effect> {
    let Some((kind, items)) = m.clip.clone() else {
        return Vec::new();
    };
    let tab = m.tab();
    if tab.search.is_some() || is_virtual(&tab.path) {
        return Vec::new();
    }
    let dest = tab.path.clone();
    vec![Effect::CheckConflicts(PendingOp { kind, items, dest })]
}

fn conflicts_checked(
    m: &mut Model,
    op: PendingOp,
    conflicts: Vec<(PathBuf, PathBuf)>,
) -> Vec<Effect> {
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
    let id = alloc(m);
    m.conflict = None;
    m.progress = Some(Progress {
        id,
        done: 0,
        total: 0,
        current: String::new(),
        op: op.clone(),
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
    let dir = m.tab().path.clone();
    if is_virtual(&dir) {
        return Vec::new();
    }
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

fn transfer_finished(m: &mut Model, id: u64, ok: usize, errors: Vec<String>) -> Vec<Effect> {
    let Some(op) = m
        .progress
        .as_ref()
        .filter(|p| p.id == id)
        .map(|p| p.op.clone())
    else {
        return Vec::new();
    };
    let step = UndoStep::from_transfer(&op);
    m.progress = None;
    let text = if errors.is_empty() {
        format!("完成 {ok} 项")
    } else {
        format!("完成 {ok} 项，{} 项失败：{}", errors.len(), errors[0])
    };
    m.undo.push(step);
    m.redo.clear();
    let mut fx = toast(m, text);
    fx.extend(reload(m));
    fx
}

fn step(m: &mut Model, forward: bool) -> Vec<Effect> {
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
    vec![Effect::ApplyStep {
        step: clone,
        forward,
    }]
}

fn step_applied(m: &mut Model, result: Result<usize, String>, forward: bool) -> Vec<Effect> {
    let word = if forward { "重做" } else { "撤销" };
    match result {
        Ok(n) => {
            let mut fx = toast(m, format!("已{word}（{n} 项）"));
            fx.extend(reload(m));
            fx
        }
        Err(e) => toast(m, format!("{word}失败：{e}")),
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
                fx.push(Effect::CancelSearch { token: s.token });
            }
        }
        tab.query.clear();
        rebuild_tab(tab);
    }
    touch(m);
    fx.push(Effect::SetAddressText(m.address_text.clone()));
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
                tab.renaming = Some(i);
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
        m.tab_mut().renaming = Some(0);
        let fx = escape(&mut m);
        assert_eq!(m.tab().renaming, None);
        assert!(matches!(fx.as_slice(), [Effect::BlurText]));
    }
}
