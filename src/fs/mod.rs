//! 文件系统层：条目模型、位置、后台扫描、文件操作、展示格式。

use rustmp::runtime::prelude::CancelToken;

/// 把 CPU/IO 密集的后台任务交给 Rayon 共享工作窃取池，结果经主线程队列回投。
///
/// compose 的 `spawn_blocking` 在本工程没开 tokio/async-std feature 时退化为
/// `std::thread::spawn`：一个目录几十个 exe 就会瞬时开出几十个线程。Rayon 池按
/// CPU 核数复用固定线程，`done` 仍在主线程执行（与 compose 原语语义一致，可安全
/// 更新 `MutableState` / 提交图像缓存）。
pub(crate) fn spawn_bg<F, R>(f: F, done: impl FnOnce(R) + Send + 'static)
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    rayon::spawn(move || {
        let result = f();
        rustmp::runtime::prelude::postMainFromThread(move || done(result));
    });
}

/// 带取消令牌的 Rayon 后台任务：worker 在检查点读令牌，`done` 仍在主线程。
/// `CancelToken` 只是 `Arc<AtomicBool>`，与线程池实现无关，可直接配合 Rayon。
pub(crate) fn spawn_bg_cancellable<F, R>(
    f: F,
    done: impl FnOnce(R) + Send + 'static,
) -> CancelToken
where
    F: FnOnce(CancelToken) -> R + Send + 'static,
    R: Send + 'static,
{
    let token = CancelToken::new();
    let worker_token = token.clone();
    rayon::spawn(move || {
        let result = f(worker_token);
        rustmp::runtime::prelude::postMainFromThread(move || done(result));
    });
    token
}

pub(crate) mod appimage_icon;
pub mod archive;
pub(crate) mod deb_icon;
pub(crate) mod default_app_icon;
pub(crate) mod deps;
pub mod entry;
pub mod format;
pub mod hash;
pub mod icon;
pub mod image_decode;
pub mod open_with;
pub mod ops;
pub(crate) mod pe_icon;
pub mod places;
pub mod preview;
pub mod scan;
pub mod shell_icon;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_bg_runs_on_rayon_pool_and_reports_back() {
        let (tx, rx) = std::sync::mpsc::channel();
        let caller = std::thread::current().id();
        spawn_bg(
            || std::thread::current().id(),
            move |worker| {
                let _ = tx.send(worker);
            },
        );
        // done 经 compose 主线程队列投递；并行测试下任何线程都可能排空该队列，
        // 所以只断言 worker 在后台池、done 最终送达，不依赖 done 所在线程。
        for _ in 0..100 {
            rustmp::runtime::prelude::drainMainTasks();
            if let Ok(worker) = rx.try_recv() {
                assert_ne!(worker, caller, "worker 应在 Rayon 池，不是调用线程");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("done 未回投");
    }
}
