//! 文件管理器 —— 基于 compose-rs 的 Win11 风格多标签资源管理器。

// Windows 上用 GUI 子系统启动，不额外弹出控制台窗口。
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod fonts;
mod fs;
mod i18n;
mod mvi;
mod state;
mod ui;

use compose::WindowConfig;

fn main() {
    // `filemgr <目录>`：直接打开某个文件夹，否则进主页。
    if let Some(arg) = std::env::args_os().nth(1) {
        let raw = std::path::PathBuf::from(arg);
        let p = if raw.is_absolute() {
            raw
        } else {
            raw.canonicalize().unwrap_or(raw)
        };
        if p.is_dir() {
            state::set_start_path(p);
        }
    }
    // Linux 上确保桌面入口与图标存在，窗口管理器才能显示应用图标而不是齿轮占位符。
    fs::icon::ensure_desktop_entry();
    // 登记文本控件的输入路由（键盘 / 字符 / IME / 剪贴板 / 滚动）。
    compose::install_router();
    compose::render::run_app_with(window_config(), app::FileMgrApp);
}

/// 窗口外壳配置。
///
/// Windows / Linux：无边框，标题栏与窗口按钮全部自绘，标签页和它们同处一行（Win11 资源
/// 管理器样式）。`resizable(8)` 打开边框外的 OS 拖拽热区，否则无边框窗口没法改尺寸。
///
/// macOS：保留系统标题栏。那边无边框就改不了尺寸（winit 的 `drag_resize_window` 在 macOS
/// 返回 NotSupported），红绿灯也不能挪到右边，所以标签行退化成窗口内的第一行工具条。
fn window_config() -> WindowConfig {
    let cfg = WindowConfig::sized("文件管理器", 1280.0, 800.0);
    #[cfg(not(target_os = "macos"))]
    let cfg = cfg.undecorated().resizable(8.0);
    cfg
}
