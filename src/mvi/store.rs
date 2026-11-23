//! 存储：`dispatch` 是全世界唯一能改状态的门，效果的执行也集中在这里。
//!
//! 派发是**排队**的：一个效果在执行中再发意图（定时器、同步文件操作的回执）只会入队，
//! 不会递归归约，所以状态转移是一条串起来的流水，不会出现「改到一半又被改」。
//! 整条队列跑完后只 `bump()` 一次——比每个函数自己 bump 更少重组，也不会漏。

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::VecDeque;

use crate::fs::{open_with, ops, places, scan};
use crate::state::{self, ClipKind};

use super::{Effect, Intent, reducer};

thread_local! {
    static QUEUE: RefCell<VecDeque<Intent>> = const { RefCell::new(VecDeque::new()) };
    /// 已经在归约流水里：此时新意图只入队，不再开一层循环。
    static RUNNING: Cell<bool> = const { Cell::new(false) };
}

/// 进程启动：把首个目录的后台扫描发出去。
pub fn startup() {
    dispatch(Intent::Startup);
}

pub fn dispatch(intent: Intent) {
    QUEUE.with(|q| q.borrow_mut().push_back(intent));
    if RUNNING.with(|c| c.get()) {
        return;
    }
    RUNNING.set(true);
    let mut changed = false;
    while let Some(next) = QUEUE.with(|q| q.borrow_mut().pop_front()) {
        let (fx, dirty) = state::with_model(|m| {
            let before = m.stamp;
            let fx = reducer::reduce(m, next);
            (fx, m.stamp != before)
        });
        changed |= dirty;
        // 效果在模型借用之外跑：里面的任何调用都不可能撞进正在借用的 Model。
        for effect in fx {
            run(effect);
        }
    }
    RUNNING.set(false);
    if changed {
        state::bump();
    }
}

/// 每帧调用：后台消息转成意图进同一条流水，再做视图侧的例行同步。
pub fn pump() {
    for msg in scan::drain() {
        dispatch(msg.into());
    }
    for msg in ops::drain() {
        dispatch(msg.into());
    }
    // 文本框是平台控件，内容只能在帧里读回来——读到了用户改动就转成意图。
    if let Some(q) = state::sync_search_field() {
        dispatch(Intent::Query(q));
    }
    // 预览面板的绘制缓存（不是状态，只是给下一帧省一次磁盘读）。
    state::sync_preview();
    dispatch(Intent::FrameTick);
}

/// 执行一个效果。约定：**不许读 Model**，要结果就回投意图。
fn run(effect: Effect) {
    match effect {
        Effect::ScanDirectory {
            token,
            tab,
            path,
            show_hidden,
        } => scan::start_scan_at(token, tab, &path, show_hidden),
        Effect::Search { token, root, query } => scan::start_search_at(token, root, query),
        Effect::CancelSearch { token } => scan::cancel_search(token),
        Effect::DirSize(path) => scan::start_dir_size(path),
        Effect::Transfer {
            id,
            kind,
            items,
            dest,
            policy,
        } => match kind {
            ClipKind::Copy => ops::start_copy_at(items, dest, policy, id),
            ClipKind::Cut => ops::start_move_at(items, dest, policy, id),
        },
        Effect::SaveViewMode { mode } => state::save_default_view_mode(mode),
        Effect::CheckConflicts(op) => {
            let conflicts = ops::conflicts(&op.items, &op.dest);
            dispatch(Intent::ConflictsChecked { op, conflicts });
        }
        Effect::Rename { from, name } => {
            let result = ops::rename(&from, &name);
            dispatch(Intent::Renamed { from, result });
        }
        Effect::Create {
            dir,
            name,
            is_dir,
            rename_after,
        } => {
            let result = if is_dir {
                ops::create_folder(&dir, &name)
            } else {
                ops::create_file(&dir, &name)
            };
            dispatch(Intent::Created {
                result,
                is_dir,
                rename_after,
            });
        }
        Effect::DeleteToBin { paths } => {
            let count = paths.len();
            let result = ops::delete_to_recycle_bin(&paths);
            dispatch(Intent::DeletedToBin { result, count });
        }
        Effect::DeleteForever { paths } => {
            let count = paths.len();
            let result = ops::delete_forever(&paths);
            dispatch(Intent::DeletedForever { result, count });
        }
        Effect::RestoreFromBin { paths } => {
            let count = paths.len();
            let result = ops::restore_from_trash(&paths);
            dispatch(Intent::RestoredFromBin { result, count });
        }
        Effect::EmptyTrash => {
            let result = ops::empty_trash();
            dispatch(Intent::EmptiedTrash { result });
        }
        Effect::ApplyStep { step, forward } => {
            let result = step.apply(forward);
            dispatch(Intent::StepApplied { result, forward });
        }
        Effect::OpenWithOs { path, what } => dispatch(Intent::ExternalDone {
            what,
            result: places::open_in_os(&path).map_err(|e| e.to_string()),
        }),
        Effect::ListOpenWithApps { paths } => {
            let apps = open_with::candidates(&paths);
            dispatch(Intent::OpenWithApps { paths, apps });
        }
        Effect::LaunchOpenWith { paths, app } => dispatch(Intent::ExternalDone {
            what: "打开",
            result: open_with::open_with_app(&paths, &app).map_err(|e| e.to_string()),
        }),
        Effect::OpenWithDefault { path, app_id } => {
            let app = open_with::app_from_id(&app_id).unwrap_or_else(open_with::system_app);
            dispatch(Intent::ExternalDone {
                what: "打开",
                result: open_with::open_with_app(&[path], &app).map_err(|e| e.to_string()),
            });
        }
        Effect::SaveOpenWithDefault { ext, app_id } => {
            state::save_default_open_with(&ext, &app_id)
        }
        Effect::Reveal(path) => dispatch(Intent::ExternalDone {
            what: "定位",
            result: places::reveal_in_os(&path).map_err(|e| e.to_string()),
        }),
        Effect::OpenTerminal(path) => dispatch(Intent::ExternalDone {
            what: "打开终端",
            result: places::open_terminal(&path).map_err(|e| e.to_string()),
        }),
        Effect::WriteClipboard(text) => dispatch(Intent::ExternalDone {
            // 写失败不影响应用内粘贴，只影响「复制路径」那条乐观提示。
            what: "复制路径",
            result: compose::platform::services::clipboard::set_text(&text)
                .map_err(|e| e.to_string()),
        }),
        Effect::Minimize => {
            if let Some(win) = compose::render::current_window() {
                compose::render::set_minimized(win, true)
            }
        }
        Effect::SetMaximized(on) => {
            if let Some(win) = compose::render::current_window() {
                compose::render::set_maximized(win, on)
            }
        }
        Effect::Close => {
            if let Some(win) = compose::render::current_window() {
                compose::render::close_window(win)
            }
        }
        Effect::ApplyWindowStyle => state::apply_window_style(),
        Effect::BlurText => compose::input_router::blur(),
        Effect::FocusField(kind) => state::request_field_focus(kind),
        Effect::SetRenameText(text) => state::rename_text().set(text),
        Effect::SetAddressText(text) => state::sync_address_field(&text),
        Effect::SetDark(on) => state::dark_state().set(on),
        Effect::SetTheme(id) => state::set_theme_id(id),
        Effect::SetLiquidGlass(on) => {
            compose::material::SetLiquidGlass(on);
            state::save_liquid_glass(on);
        }
        Effect::SetLanguage(lang) => crate::i18n::set_lang(&lang),
        Effect::ToastTimer { seq } => {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(2800));
                compose::runtime::post_to_main(move || dispatch(Intent::ToastExpired { seq }));
            });
        }
        Effect::WakeFrames => compose::async_rt::wake_main(),
        Effect::DetectViewport => {
            // 改窗口尺寸只触发重排、不触发重组：面包屑折叠这类「组合期按视口算的分支」
            // 会停在旧尺寸上。必须走 post_to_main——帧驱动里 bump 的那一刻视口还没更新。
            if state::viewport_changed() {
                compose::runtime::post_to_main(state::bump);
            }
        }
    }
}
