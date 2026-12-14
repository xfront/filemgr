//! 文件管理器 —— 基于同级 rustmp 的 Win11 风格多标签资源管理器。

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
#![allow(non_snake_case)]

mod app;
mod fonts;
#[allow(dead_code)]
mod fs;
mod i18n;
#[allow(dead_code)]
mod mvi;
#[allow(dead_code)]
mod state;
#[allow(dead_code)]
mod ui;

use std::time::Instant;

use rustmp::animation::driver::onAnimationFrame;
use rustmp::desktop::winit::event::WindowEvent;
use rustmp::desktop::winit::keyboard::{Key, NamedKey};
use rustmp::desktop::{
    ComponentButton, DesktopApp, EventLoop, TrayConfig, TrayHandle, TrayMenuItem, WheelDelta,
    WindowConfig, WindowEventComponent, TRAY_HIDE, TRAY_QUIT, TRAY_SHOW,
};

/// 窗口事件组件：尺寸 / 指针 / 快捷键 / 右键菜单。
struct ShellComponent {
    bg_press: Option<(f32, f32)>,
    last_bg_tap: Option<Instant>,
    split_drag: Option<bool>,
    scroll_drag: Option<(ScrollTarget, crate::ui::ScrollDrag)>,
    /// 正在预览文本区拖选：移动时持续更新选区当前端。
    text_select_drag: bool,
}

#[derive(Clone, Copy)]
enum ScrollTarget {
    List,
    Sidebar,
    Preview,
}

impl Default for ShellComponent {
    fn default() -> Self {
        Self {
            bg_press: None,
            last_bg_tap: None,
            split_drag: None,
            scroll_drag: None,
            text_select_drag: false,
        }
    }
}

/// 标题栏里可拖动/双击的空白区：排除导航键、标签页、窗口按钮。
fn titlebar_background(x: f32, y: f32, w: f32) -> bool {
    if y >= 40.0 || x >= w - 144.0 {
        return false;
    }
    if x < 106.0 {
        return x >= 96.0;
    }
    let tabs_end = 106.0 + state::tab_count() as f32 * 200.0 + 56.0;
    x >= tabs_end
}

impl WindowEventComponent for ShellComponent {
    fn onResize(&mut self, _app: &mut DesktopApp, _window: rustmp::prelude::WindowId, w: f32, h: f32) {
        state::set_viewport(w, h);
    }

    fn onCursorMoved(&mut self, app: &mut DesktopApp, window: rustmp::prelude::WindowId, x: f64, y: f64) {
        let (xf, yf) = (x as f32, y as f32);
        state::set_pointer(xf, yf);
        // 拖动会话期间不刷新悬停高亮，避免跟随指针闪烁；其余移动更新一次悬停目标。
        if self.scroll_drag.is_none()
            && self.split_drag.is_none()
            && !self.text_select_drag
            && !ui::list::is_marquee_active()
        {
            ui::hover::update(xf, yf);
        }
        if let Some((target, drag)) = self.scroll_drag {
            let scroll = drag.scrollAt(yf);
            match target {
                ScrollTarget::List => ui::list::set_scroll_from_drag(scroll),
                ScrollTarget::Sidebar => ui::shell::set_sidebar_scroll_from_drag(scroll),
                ScrollTarget::Preview => {
                    let (vw, vh) = state::viewport();
                    let pane_y = 40.0 + 46.0 + 40.0;
                    let pane_h = (vh - pane_y - 26.0).max(0.0);
                    let pw = if state::peek(|m| m.show_preview) {
                        ui::shell::preview_width(vw)
                    } else {
                        0.0
                    };
                    ui::preview::set_scroll_from_drag(scroll, pane_y, pane_h, pw);
                }
            }
            return;
        }
        if let Some(is_preview) = self.split_drag {
            let vw = state::viewport().0;
            if is_preview {
                ui::shell::set_preview_ratio((vw - xf) / vw);
            } else {
                ui::shell::set_sidebar_ratio(xf / vw);
            }
            return;
        }
        if self.text_select_drag {
            let (vw, vh) = state::viewport();
            let preview = if state::peek(|m| m.show_preview) {
                ui::shell::preview_width(vw)
            } else {
                0.0
            };
            if preview > 0.0 {
                let pane_y = 40.0 + 46.0 + 40.0;
                let pane_h = (vh - pane_y - 26.0).max(0.0);
                if let Some(off) = ui::preview::text_offset_at(
                    xf, yf, vw - preview, pane_y, preview, pane_h, true,
                ) {
                    ui::preview::update_text_selection(off);
                }
            }
            return;
        }
        let (vw, vh) = state::viewport();
        let list_left = ui::shell::sidebar_width(vw);
        let list_top = 40.0 + 46.0 + 40.0
            + if state::error_text().is_some() { 26.0 } else { 0.0 };
        ui::list::move_marquee(xf - list_left, yf - list_top);
        let preview = if state::peek(|m| m.show_preview) {
            ui::shell::preview_width(vw)
        } else {
            0.0
        };
        let list_w = (vw - list_left - preview).max(200.0);
        let dest = if xf < list_left {
            ui::shell::sidebar_drop_target_at(xf, yf)
        } else if xf < list_left + list_w && yf >= list_top && yf < vh - 26.0 {
            ui::list::row_at(xf, yf, list_left, list_top, list_w)
                .and_then(|r| state::row_entry(r))
                .filter(|e| e.is_dir)
                .map(|e| e.path)
        } else {
            None
        };
        ui::list::move_item_drag(xf - list_left, yf - list_top, dest);
        if let Some((sx, sy)) = self.bg_press {
            if (xf - sx).abs() + (yf - sy).abs() > 6.0 {
                self.bg_press = None;
                self.last_bg_tap = None;
                app.startWindowDrag(window);
            }
        }
    }

    fn onKeyboard(
        &mut self,
        app: &mut DesktopApp,
        _window: rustmp::prelude::WindowId,
        key: &Key<&str>,
        _consumed: bool,
    ) -> bool {
        let name = match key {
            Key::Character(c) => c.to_string(),
            Key::Named(NamedKey::F2) => "F2".to_string(),
            Key::Named(NamedKey::F3) => "F3".to_string(),
            Key::Named(NamedKey::F5) => "F5".to_string(),
            Key::Named(NamedKey::F6) => "F6".to_string(),
            Key::Named(NamedKey::F9) => "F9".to_string(),
            Key::Named(NamedKey::Enter) => "Enter".to_string(),
            Key::Named(NamedKey::Escape) => "Escape".to_string(),
            Key::Named(NamedKey::Backspace) => "Backspace".to_string(),
            Key::Named(NamedKey::Delete) => "Delete".to_string(),
            Key::Named(NamedKey::ArrowUp) => "ArrowUp".to_string(),
            Key::Named(NamedKey::ArrowDown) => "ArrowDown".to_string(),
            Key::Named(NamedKey::Home) => "Home".to_string(),
            Key::Named(NamedKey::End) => "End".to_string(),
            Key::Named(NamedKey::Space) => "Space".to_string(),
            Key::Named(NamedKey::PageUp) => "PageUp".to_string(),
            Key::Named(NamedKey::PageDown) => "PageDown".to_string(),
            _ => return false,
        };
        // 事件侧同步修饰键：routeInteraction 先于本组件运行，以它的快照为准，
        // 同时保留 ModifiersChanged 里的 Alt/Super 状态。
        let (ctrl, shift) = app.modifier_keys();
        let mut m = ui::input::mods();
        m.ctrl = ctrl;
        m.shift = shift;
        ui::input::set_mods(m);
        ui::input::on_raw_key(&name)
    }

    fn onPointerUp(
        &mut self,
        _app: &mut DesktopApp,
        _window: rustmp::prelude::WindowId,
        _button: ComponentButton,
        x: f32,
        y: f32,
    ) {
        self.split_drag = None;
        self.scroll_drag = None;
        self.text_select_drag = false;
        self.bg_press = None;
        ui::hover::update(x, y);
        let blank_click = ui::list::is_marquee_active();
        if let Some(paths) = ui::list::end_marquee() {
            crate::mvi::dispatch(crate::mvi::Intent::Marquee { paths, add: false });
        } else if blank_click {
            // 空白单击：改名中确认收尾，否则取消选择。
            if let Some(path) = state::rename_path() {
                if state::rename_row().is_none() {
                    crate::mvi::dispatch(crate::mvi::Intent::CancelRename);
                } else {
                    crate::mvi::dispatch(crate::mvi::Intent::CommitRename {
                        path,
                        name: state::rename_text().get(),
                    });
                }
            } else {
                crate::mvi::dispatch(crate::mvi::Intent::ClearSelection);
            }
        }
        if let Some((items, dest)) = ui::list::end_item_drag() {
            crate::mvi::dispatch(crate::mvi::Intent::DropItems {
                kind: state::ClipKind::Cut,
                items,
                dest,
            });
        }
    }

    fn onMouseWheel(
        &mut self,
        _app: &mut DesktopApp,
        _window: rustmp::prelude::WindowId,
        delta: WheelDelta,
        x: f32,
        _y: f32,
    ) {
        let (_, dy) = delta.pixels();
        let (vw, _) = state::viewport();
        let sw = ui::shell::sidebar_width(vw);
        let pw = if state::peek(|m| m.show_preview) {
            ui::shell::preview_width(vw)
        } else {
            0.0
        };
        // 滚轮是用户主动定位：先关掉键盘焦点跟随，避免下一帧被拽回焦点行。
        crate::mvi::dispatch(crate::mvi::Intent::WheelScrolled);
        if x < sw {
            ui::shell::sidebar_scroll_by_pixels(dy);
        } else if pw > 0.0 && x >= vw - pw {
            let pane_y = 40.0 + 46.0 + 40.0;
            let pane_h = (state::viewport().1 - pane_y - 26.0).max(0.0);
            if !ui::preview::scroll_preview(dy, pane_y, pane_h, pw) {
                ui::list::scroll_by_pixels(dy);
            }
        } else {
            ui::list::scroll_by_pixels(dy);
        }
    }

    fn onPointerDown(
        &mut self,
        app: &mut DesktopApp,
        window: rustmp::prelude::WindowId,
        button: ComponentButton,
        x: f32,
        y: f32,
    ) {
        state::set_pointer(x, y);
        let (ctrl, shift) = app.modifier_keys();
        state::set_mods(ctrl, shift);
        if matches!(button, ComponentButton::Primary) {
            let (vw, vh) = state::viewport();
            // 地址栏编辑态：点地址栏以外放弃编辑（地址栏 y∈[86,126]，x 到搜索框右缘）。
            if state::address_edit() {
                let addr_y = 40.0 + 46.0;
                let in_addr = y >= addr_y && y < addr_y + 40.0 && x >= 0.0 && x <= vw;
                if !in_addr {
                    crate::mvi::dispatch(crate::mvi::Intent::EndAddress {
                        apply: false,
                        text: state::address_state().get(),
                    });
                }
            }
            let list_left = ui::shell::sidebar_width(vw);
            let list_top = 40.0 + 46.0 + 40.0
                + if state::error_text().is_some() { 26.0 } else { 0.0 };
            let preview = if state::peek(|m| m.show_preview) {
                ui::shell::preview_width(vw)
            } else {
                0.0
            };
            let list_w = (vw - list_left - preview).max(200.0);
            let (side_y, side_h) = ui::shell::sidebar_pane(vh);
            // 滚动条滑块/轨道优先于分隔条：两者命中区在 pane 右缘重叠，
            // 先判 splitter 会让滑块与轨道点不到；之外才轮到分隔条。
            if let Some(drag) = ui::list::scrollbar_hit(
                x, y, list_left, list_top, list_w, (vh - list_top - 26.0).max(0.0),
            ) {
                ui::list::set_scroll_from_drag(drag.scrollAt(y));
                self.scroll_drag = Some((ScrollTarget::List, drag));
                crate::mvi::dispatch(crate::mvi::Intent::WheelScrolled);
                return;
            }
            if let Some(drag) = ui::shell::sidebar_scrollbar_hit(x, y, list_left, side_y, side_h) {
                ui::shell::set_sidebar_scroll_from_drag(drag.scrollAt(y));
                self.scroll_drag = Some((ScrollTarget::Sidebar, drag));
                return;
            }
            if preview > 0.0 {
                let pane_y = 40.0 + 46.0 + 40.0;
                let pane_h = (vh - pane_y - 26.0).max(0.0);
                if let Some(drag) = ui::preview::scrollbar_hit(
                    x, y, vw - preview, pane_y, preview, pane_h,
                ) {
                    ui::preview::set_scroll_from_drag(drag.scrollAt(y), pane_y, pane_h, preview);
                    self.scroll_drag = Some((ScrollTarget::Preview, drag));
                    return;
                }
                // 文本预览区按下即开始拖选；命中后再判分隔条，避免抢占右侧 splitter。
                if let Some(off) = ui::preview::text_offset_at(
                    x, y, vw - preview, pane_y, preview, pane_h, false,
                ) {
                    ui::preview::begin_text_selection(off);
                    self.text_select_drag = true;
                    return;
                }
            }
            if let Some(split) = ui::shell::is_splitter(x, y, vw, vh) {
                self.split_drag = Some(split);
                return;
            }
            // 菜单内按下不要在这里关：菜单项在 Released 阶段才触发，
            // 提前关掉会注销命中区导致点击丢失（子菜单同理）。
            if state::menu_snapshot().open && !ui::menu::hit_test(x, y) {
                crate::mvi::dispatch(crate::mvi::Intent::CloseMenu);
            }
            let w = state::viewport().0;
            if titlebar_background(x, y, w) {
                let now = Instant::now();
                let double = self.last_bg_tap.is_some_and(|t| now.duration_since(t).as_millis() < 400);
                if double {
                    self.last_bg_tap = None;
                    self.bg_press = None;
                    crate::mvi::dispatch(crate::mvi::Intent::ToggleMaximize);
                    return;
                }
                self.last_bg_tap = Some(now);
                self.bg_press = Some((x, y));
                // Wayland 只能在按下上下文里发起移动；X11 等平台等移动阈值再发起。
                if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                    app.startWindowDrag(window);
                }
                return;
            }
            if x >= list_left && x < list_left + list_w && y >= list_top && y < vh - 26.0 {
                // 详情表头点排序：交由表头命中区处理，别当空白点击清空选择/改名。
                if state::view_mode() == state::ViewMode::Details
                    && y < list_top + ui::list::HEADER_H
                {
                    return;
                }
                if let Some(row) = ui::list::row_at(x, y, list_left, list_top, list_w) {
                    if let Some(entry) = state::row_entry(row) {
                        let selected = state::selected_paths();
                        let paths = if selected.contains(&entry.path) {
                            selected
                        } else {
                            vec![entry.path.clone()]
                        };
                        ui::list::begin_item_drag(paths, x - list_left, y - list_top);
                    }
                } else {
                    ui::list::begin_marquee(x - list_left, y - list_top);
                }
            }
            return;
        }
        if !matches!(button, ComponentButton::Secondary) {
            return;
        }
        let list_top = 40.0 + 46.0 + 40.0
            + if state::error_text().is_some() { 26.0 } else { 0.0 };
        let (vw, vh) = state::viewport();
        let list_left = ui::shell::sidebar_width(vw);
        let preview = if state::peek(|m| m.show_preview) {
            ui::shell::preview_width(vw)
        } else {
            0.0
        };
        let list_w = (vw - list_left - preview).max(200.0);
        if preview > 0.0
            && x >= vw - preview
            && ui::preview::archive_context(list_top, vh - 26.0 - list_top)
        {
            return;
        }
        if preview > 0.0 && x >= vw - preview {
            let pane_y = 40.0 + 46.0 + 40.0;
            let pane_h = (vh - pane_y - 26.0).max(0.0);
            if ui::preview::text_context(vw - preview, pane_y, preview, pane_h) {
                return;
            }
        }
        match ui::list::row_at(x, y, list_left, list_top, list_w) {
            Some(row) => ui::list::row_context(row),
            None => ui::menu::open_context_at(ui::menu::ContextTarget::Blank),
        }
    }

    fn onFocusLost(&mut self, _app: &mut DesktopApp, _window: rustmp::prelude::WindowId) {
        ui::hover::clear();
    }
}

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
    fs::icon::ensure_desktop_entry();
    fonts::install_text_context();
    i18n::ensure_files();

    let mut app = DesktopApp::new();
    // 帧泵：后台回执、扫描结果与定时动作都靠它进入 MVI 流水。
    let frame = onAnimationFrame(|_| mvi::pump());
    let _ = frame;
    mvi::startup();
    // 外部配置的玻璃态要在首帧组合之前推给框架，否则启动后画面与配置不一致。
    rustmp::material3::prelude::setLiquidGlass(state::liquid_glass_default());

    let main_window = app.openWindowWithEvents(
        WindowConfig::new("文件管理器").size(1280, 800).undecorated(),
        |_, _, event| {
            if let WindowEvent::ModifiersChanged(mods) = event {
                let s = mods.state();
                ui::input::set_mods(ui::input::Mods {
                    ctrl: s.control_key(),
                    shift: s.shift_key(),
                    alt: s.alt_key(),
                    meta: s.super_key(),
                });
            }
        },
        || app::root_content(),
    );
    app.registerEventComponent(main_window, Box::new(ShellComponent::default()));

    let event_loop = EventLoop::new().expect("failed to create event loop");

    // 系统托盘：左键恢复主窗口；菜单支持显示 / 隐藏 / 退出。
    // 无托盘环境（如容器 / 无桌面会话）只告警，主窗口仍可启动。
    let mut tray_config = TrayConfig::default();
    tray_config.tooltip = "文件管理器".into();
    tray_config.items = vec![
        TrayMenuItem::action(TRAY_SHOW, "显示主窗口"),
        TrayMenuItem::action(TRAY_HIDE, "隐藏主窗口"),
        TrayMenuItem::Separator,
        TrayMenuItem::action(TRAY_QUIT, "退出"),
    ];
    match TrayHandle::new(event_loop.create_proxy(), tray_config) {
        Ok(tray) => app.setTray(tray, main_window),
        Err(err) => eprintln!("system tray unavailable: {err}"),
    }

    app.run(event_loop);
}
