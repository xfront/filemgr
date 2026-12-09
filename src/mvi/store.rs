//! 存储：`dispatch` 是全世界唯一能改状态的门，效果的执行也集中在这里。
//!
//! 派发是**排队**的：一个效果在执行中再发意图（定时器、同步文件操作的回执）只会入队，
//! 不会递归归约，所以状态转移是一条串起来的流水，不会出现「改到一半又被改」。
//! 整条队列跑完后只 `bump()` 一次——比每个函数自己 bump 更少重组，也不会漏。

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::VecDeque;

use compose::async_rt::spawn_blocking;

use crate::fs::{open_with, ops, places, scan};
use crate::state::{self, ClipKind, MainLazy};

use super::{Effect, Intent, reducer};

static QUEUE: MainLazy<RefCell<VecDeque<Intent>>> = MainLazy::new(|| RefCell::new(VecDeque::new()));
/// 已经在归约流水里：此时新意图只入队，不再开一层循环。
static RUNNING: MainLazy<Cell<bool>> = MainLazy::new(|| Cell::new(false));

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
    for msg in crate::fs::preview::drain() {
        match msg {
            crate::fs::preview::Msg::Ready { path, data } => match data {
                Ok(data) => state::apply_preview_data(&path, data),
                Err(message) => state::apply_preview_data(
                    &path,
                    crate::fs::preview::PreviewData::Error { message },
                ),
            },
        }
    }
    // 文本框是平台控件，内容只能在帧里读回来——读到了用户改动就转成意图。
    if let Some(q) = state::sync_search_field() {
        dispatch(Intent::Query(q));
    }
    // 预览面板的绘制缓存（不是状态，只是给下一帧省一次磁盘读）。
    state::sync_preview();
    dispatch(Intent::FrameTick);
}

/// 写系统剪贴板。X11 下 `Clipboard` 一 drop 就失去 selection owner，剪贴板管理器
/// 可能还没读到内容；在后台线程里用 `SetExtLinux::wait_until` 继续服务一小段时间。
#[cfg(target_os = "linux")]
fn write_clipboard(text: String) {
    std::thread::spawn(move || {
        let result = (|| -> Result<(), String> {
            use arboard::{Clipboard, SetExtLinux};
            let mut ctx = Clipboard::new().map_err(|e| e.to_string())?;
            let until = std::time::Instant::now() + std::time::Duration::from_millis(1200);
            ctx.set()
                .wait_until(until)
                .text(text)
                .map_err(|e| e.to_string())
        })();
        compose::runtime::post_to_main(move || {
            dispatch(Intent::ExternalDone {
                what: "复制路径",
                result,
            });
        });
    });
}

#[cfg(not(target_os = "linux"))]
fn write_clipboard(text: String) {
    let result = compose::platform::services::clipboard::set_text(&text).map_err(|e| e.to_string());
    dispatch(Intent::ExternalDone {
        what: "复制路径",
        result,
    });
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
        Effect::Search {
            token,
            owner,
            root,
            query,
            show_hidden,
        } => scan::start_search_at(token, owner, root, query, show_hidden),
        Effect::CancelSearch { token, owner } => scan::cancel_search(owner, token),
        Effect::PauseTransfer { id } => ops::pause_transfer(id),
        Effect::ResumeTransfer { id } => ops::resume_transfer(id),
        Effect::CancelTransfer { id } => ops::cancel(id),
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
        // 目录树的移动/删除/复制可能跑很久（大文件或几万个文件），一律丢阻塞池，
        // 结果经主线程回投成 Intent；UI 线程只负责改模型和重绘。
        Effect::DeleteToBin { paths } => {
            let count = paths.len();
            spawn_blocking(
                move || ops::delete_to_recycle_bin(&paths),
                move |result| dispatch(Intent::DeletedToBin { result, count }),
            );
        }
        Effect::DeleteForever { paths } => {
            let count = paths.len();
            spawn_blocking(
                move || ops::delete_forever(&paths),
                move |result| dispatch(Intent::DeletedForever { result, count }),
            );
        }
        Effect::RestoreFromBin { paths } => {
            let count = paths.len();
            spawn_blocking(
                move || ops::restore_from_trash(&paths),
                move |result| dispatch(Intent::RestoredFromBin { result, count }),
            );
        }
        Effect::EmptyTrash => {
            spawn_blocking(ops::empty_trash, move |result| {
                dispatch(Intent::EmptiedTrash { result })
            });
        }
        Effect::ApplyStep { step, forward } => {
            spawn_blocking(
                move || step.apply(forward),
                move |result| dispatch(Intent::StepApplied { result, forward }),
            );
        }
        // 外部进程可能等窗口关闭、枚举候选要扫系统目录，同样不留在 UI 线程。
        Effect::OpenWithOs { path, what } => {
            spawn_blocking(
                move || places::open_in_os(&path).map_err(|e| e.to_string()),
                move |result| dispatch(Intent::ExternalDone { what, result }),
            );
        }
        Effect::ListOpenWithApps { paths } => {
            let query = paths.clone();
            spawn_blocking(
                move || open_with::candidates(&query),
                move |apps| dispatch(Intent::OpenWithApps { paths, apps }),
            );
        }
        Effect::LaunchOpenWith { paths, app } => {
            spawn_blocking(
                move || open_with::open_with_app(&paths, &app).map_err(|e| e.to_string()),
                move |result| dispatch(Intent::ExternalDone { what: "打开", result }),
            );
        }
        Effect::OpenWithDefault { path, app_id } => {
            spawn_blocking(
                move || {
                    let app = open_with::app_from_id(&app_id).unwrap_or_else(open_with::system_app);
                    open_with::open_with_app(&[path], &app).map_err(|e| e.to_string())
                },
                move |result| dispatch(Intent::ExternalDone { what: "打开", result }),
            );
        }
        Effect::SaveOpenWithDefault { ext, app_id } => {
            state::save_default_open_with(&ext, &app_id)
        }
        Effect::Reveal(path) => {
            spawn_blocking(
                move || places::reveal_in_os(&path).map_err(|e| e.to_string()),
                move |result| dispatch(Intent::ExternalDone { what: "定位", result }),
            );
        }
        Effect::OpenTerminal(path) => {
            spawn_blocking(
                move || places::open_terminal(&path).map_err(|e| e.to_string()),
                move |result| dispatch(Intent::ExternalDone { what: "打开终端", result }),
            );
        }
        // 写失败不影响应用内粘贴，只影响「复制路径」那条乐观提示。
        Effect::WriteClipboard(text) => write_clipboard(text),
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
        Effect::SetAddressText(text) => {
            state::sync_address_field(&places::address_text(std::path::Path::new(&text)));
        }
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
        Effect::DeferTransferFinished { intent, delay_ms } => {
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                compose::runtime::post_to_main(move || dispatch(*intent));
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
