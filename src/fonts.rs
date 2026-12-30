//! rustmp 自带 Segoe UI / MiSans 回退字体集合，并由 `DesktopApp::run` 初始化文本上下文。
//! 这里保留入口，方便以后接入应用本地字体。

/// 兼容旧入口；rustmp 已在应用启动时完成文字上下文初始化。
pub fn install_text_context() {}
