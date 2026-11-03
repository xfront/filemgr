//! 文件管理器 —— 基于 compose-rs 的 Win11 风格多标签资源管理器。

mod app;
mod fonts;
mod fs;
mod state;
mod ui;

use compose::WindowConfig;

fn main() {
    // `filemgr <目录>`：直接打开某个文件夹，否则进主页。
    if let Some(arg) = std::env::args().nth(1) {
        let raw = std::path::PathBuf::from(arg);
        let p = if raw.is_absolute() { raw } else { raw.canonicalize().unwrap_or(raw) };
        if p.is_dir() {
            state::set_start_path(p);
        }
    }
    // 登记文本控件的输入路由（键盘 / 字符 / IME / 剪贴板 / 滚动）。
    compose_material::install_router();
    compose::render::run_app_with(
        WindowConfig::sized("文件管理器", 1280.0, 800.0),
        app::FileMgrApp,
    );
}
