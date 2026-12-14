//! 应用根组合：只负责主题包装与外壳入口，副作用在 main 里注册。

use rustmp::material3::prelude::MaterialTheme;
use rustmp::material3::theme::{Shapes, Typography};

use crate::state;
use crate::ui;

/// 窗口内容入口。主题 / 语言 / 模型状态都由 [`ui::shell::Shell`] 读取并登记重组依赖。
pub fn root_content() {
    let dark = state::dark_state().get();
    let theme_id = state::theme_state().get();
    MaterialTheme(
        ui::theme::scheme(dark, theme_id),
        Typography::default(),
        Shapes::default(),
        || {
            ui::input::install_shortcuts();
            ui::shell::Shell();
        },
    );
}
