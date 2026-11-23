//! 应用入口：主题、浮层宿主、每帧把后台消息灌进 MVI 流水、全局快捷键。

use compose::layout::{Alignment, Box, Modifier};
use compose::material::{ColorScheme, MaterialTheme, liquid_glass_state, theme_colors};
use compose::OverlayHost;
use compose::render::App;
use compose::material::widgets::LiquidGlassWallpaper;
use compose::runtime::{add_frame_driver, remember};

use crate::mvi;
use crate::state;
use crate::ui;

pub struct FileMgrApp;

impl App for FileMgrApp {
    fn theme(&self) -> ColorScheme {
        ui::theme::scheme(false, state::theme_id())
    }

    fn content(&self) {
        crate::fonts::install_text_context();
        ui::input::install_shortcuts();
        // remember 保证句柄只登记一次：帧泵每帧把后台消息转成意图，启动意图只发一次。
        remember(|| {
            crate::i18n::ensure_files();
            compose::material::SetLiquidGlass(state::liquid_glass_default());
            add_frame_driver(mvi::pump);
            mvi::startup();
        });

        // 主题 / 暗色 / 液态玻璃都要在 content() 里读一次，切换后整棵子树重组。
        let dark = state::dark_state().get();
        let theme_id = state::theme_state().get();
        let glass = liquid_glass_state().get();
        let _lang = crate::i18n::lang_state().read_clone();
        MaterialTheme(ui::theme::scheme(dark, theme_id), move || {
            OverlayHost(Modifier::new().fill_max_size(), move || {
                Box(
                    Modifier::new().fill_max_size(),
                    Alignment::TopStart,
                    move || {
                        // 毛玻璃要有内容可模糊；和 Story 一样在底层铺彩色壁纸，否则开关看不出变化。
                        if glass {
                            LiquidGlassWallpaper(theme_colors());
                        }
                        let _ = state::revision_state().get();
                        ui::shell::shell();
                    },
                );
            });
        });
    }
}
