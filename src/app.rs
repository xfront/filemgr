//! 应用入口：主题、浮层宿主、每帧回收后台消息、全局快捷键。

use compose::layout::Modifier;
use compose::material::{ColorScheme, MaterialTheme};
use compose::render::App;
use compose::runtime::{add_frame_driver, remember};

use crate::state;
use crate::ui;

pub struct FileMgrApp;

impl App for FileMgrApp {
    fn theme(&self) -> ColorScheme {
        ui::theme::scheme(false)
    }

    fn content(&self) {
        crate::fonts::install_text_context();
        ui::input::install_shortcuts();
        // 后台扫描 / 传输结果每帧回收；remember 保证句柄只登记一次。
        remember(|| add_frame_driver(state::pump));

        // 暗色切换：content() 读 dark_state → 换肤时整棵主题子树重组。
        let dark = state::dark_state().get();
        MaterialTheme(ui::theme::scheme(dark), move || {
            compose_material::OverlayHost(Modifier::new().fill_max_size(), move || {
                let _ = state::revision_state().get();
                ui::shell::shell();
            });
        });
    }
}
