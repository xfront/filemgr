//! 应用外壳：按 Win11 文件管理器布局，用 rustmp-material3 控件绘制标题栏、命令栏、
//! 面包屑地址栏、导航树、图标网格与状态栏。

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rustmp::material3::prelude::{
    Alignment, Canvas, Column, HorizontalAlignment, HorizontalArrangement, IconButton, InputField,
    InputFieldState, LayoutBox, Modifier, Row, SearchInput, VerticalAlignment, VerticalArrangement,
    currentColorScheme, mutableInteractionSourceOf, mutableStateOf, remember,
};
use rustmp::runtime::prelude::currentComposer;
use rustmp::runtime::runtime::DrawCmd;

use crate::fs::places;
use crate::i18n::t;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, ViewMode};

use super::{dialogs, focus, icons, list, menu, preview, widgets};

const TITLE_H: f32 = 40.0;
const CMD_H: f32 = 46.0;
const ADDR_H: f32 = 40.0;
const STATUS_H: f32 = 26.0;

// 命令栏几何单一真源：`Row` 排布与 `command_rect` 命中表共用，避免漂移。
const CMD_BTN_Y: f32 = 3.0;
const CMD_BTN_H: f32 = 40.0;
const CMD_NEW_W: f32 = 76.0;
const CMD_MAIN_W: f32 = 72.0;
const CMD_ICON_W: f32 = 40.0;
const CMD_GAP: f32 = 4.0;
const CMD_LEFT_X: f32 = 8.0;
const CMD_RIGHT_MARGIN: f32 = 10.0;

static SIDEBAR_RATIO: state::MainLazy<Cell<f32>> = state::MainLazy::new(|| Cell::new(0.17));
static PREVIEW_RATIO: state::MainLazy<Cell<f32>> = state::MainLazy::new(|| Cell::new(0.30));

pub fn sidebar_width(vw: f32) -> f32 {
    // 首帧 viewport 可能还是 0：上界必须不小于下界，否则 f32::clamp 会 panic。
    let hi = (vw * 0.4).max(1.0);
    let lo = 160.0f32.min(hi);
    (vw * SIDEBAR_RATIO.with(|r| r.get())).clamp(lo, hi)
}

pub fn preview_width(vw: f32) -> f32 {
    let hi = (vw * 0.45).max(1.0);
    let lo = 220.0f32.min(hi);
    (vw * PREVIEW_RATIO.with(|r| r.get())).clamp(lo, hi)
}

pub fn set_sidebar_ratio(ratio: f32) {
    let next = ratio.clamp(0.12, 0.4);
    if (SIDEBAR_RATIO.with(|r| r.get()) - next).abs() > f32::EPSILON {
        SIDEBAR_RATIO.with(|r| r.set(next));
        state::bump();
    }
}

pub fn set_preview_ratio(ratio: f32) {
    let next = ratio.clamp(0.15, 0.45);
    if (PREVIEW_RATIO.with(|r| r.get()) - next).abs() > f32::EPSILON {
        PREVIEW_RATIO.with(|r| r.set(next));
        state::bump();
    }
}

/// 侧栏树节点的拖放落点：只接受真实目录，且按当前滚动偏移换算。
pub fn sidebar_drop_target_at(x: f32, y: f32) -> Option<std::path::PathBuf> {
    let vw = state::viewport().0;
    let sw = sidebar_width(vw);
    let pane_y = 40.0 + 46.0 + 40.0;
    if x >= sw || y < pane_y {
        return None;
    }
    let rows = cached_nav_rows();
    let row_h = 31.0f32;
    let max = ((state::viewport().1 - pane_y - STATUS_H - 8.0) / row_h)
        .floor().max(0.0) as usize;
    let skip = SIDEBAR_SCROLL.with(|s| s.get()).min(rows.len().saturating_sub(max));
    let i = skip + ((y - pane_y - 6.0) / row_h).floor().max(0.0) as usize;
    let row = rows.get(i)?;
    if row.section || row.path.as_os_str().is_empty() {
        return None;
    }
    Some(row.path.clone())
}

pub fn is_splitter(x: f32, y: f32, vw: f32, vh: f32) -> Option<bool> {
    if y < 40.0 + 46.0 + 40.0 || y > vh - STATUS_H {
        return None;
    }
    let side = sidebar_width(vw);
    if (x - side).abs() <= 4.0 {
        return Some(false);
    }
    let preview_x = vw - preview_width(vw);
    if state::peek(|m| m.show_preview) && (x - preview_x).abs() <= 4.0 {
        return Some(true);
    }
    None
}

static SIDEBAR_SCROLL: state::MainLazy<Cell<usize>> =
    state::MainLazy::new(|| Cell::new(0));

pub fn sidebar_scroll_by_rows(delta: i32) {
    let changed = SIDEBAR_SCROLL.with(|s| {
        let cur = s.get() as i32;
        let next = (cur + delta).max(0) as usize;
        let changed = next != s.get();
        s.set(next);
        changed
    });
    if changed {
        state::bump();
    }
}

pub fn sidebar_scroll_by_pixels(dy: f32) {
    // dy 已是滚动位置增量（正=向下），直接按行高换算。
    sidebar_scroll_by_rows((dy / 31.0).round() as i32);
}

fn src() -> rustmp::material3::prelude::MutableInteractionSource {
    mutableInteractionSourceOf()
}

/// material3 没有渐变控件：截图里列表区是左粉紫→右青绿的柔和底，用竖条带近似。
fn gradient_background(w: f32, h: f32) {
    let composer = currentComposer();
    let dark = state::dark_state().get();
    let bands = 28.0;
    for i in 0..bands as i32 {
        let t = i as f32 / (bands - 1.0);
        // 暗黑下围绕 darkColorScheme 的 background(0x1E1D22) 做微弱深紫灰渐变，
        // 浅色下保持原来的淡粉紫→淡青。
        let color = if dark {
            [0.118 - t * 0.012, 0.114 + t * 0.006, 0.133 + t * 0.010, 1.0]
        } else {
            [0.99 - t * 0.05, 0.94 + t * 0.02, 1.0 - t * 0.02, 1.0]
        };
        // 用 Path 而非 Rect：液态玻璃开启时框架的 glassify 会把面板类 Rect 升级成
        // GlassPanel，渐变条带会各自带高光轮廓变成明显横/竖线；Path 不参与升级。
        let by = i as f32 * h / bands;
        let bh = h / bands + 1.0;
        composer.draw(DrawCmd::Path {
            points: vec![(0.0, by), (w, by), (w, by + bh), (0.0, by + bh)],
            closed: true,
            fill: Some(color),
            stroke: None,
            strokeWidth: 0.0,
        });
    }
}

/// 列表区横向渐变：左侧淡粉、中间近白、右侧淡青绿，贴近目标截图的玻璃底。
fn list_gradient(x: f32, y: f32, w: f32, h: f32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let composer = currentComposer();
    let dark = state::dark_state().get();
    let bands = 36.0f32;
    for i in 0..bands as i32 {
        let t = i as f32 / (bands - 1.0);
        // 浅色：粉紫 (0.99,0.93,0.99) → 近白 (0.99,0.99,1.0) → 青绿 (0.88,0.98,0.95)。
        // 暗黑：同色相压暗到 surfaceContainer 附近，保证 onSurface 浅色文字可读。
        let (r, g, b) = if dark {
            if t < 0.5 {
                let u = t * 2.0;
                (0.185 - u * 0.025, 0.165 + u * 0.005, 0.205 + u * 0.005)
            } else {
                let u = (t - 0.5) * 2.0;
                (0.160 - u * 0.030, 0.170 + u * 0.020, 0.210 - u * 0.015)
            }
        } else if t < 0.5 {
            let u = t * 2.0;
            (0.99 - u * 0.01, 0.93 + u * 0.05, 0.99 + u * 0.01)
        } else {
            let u = (t - 0.5) * 2.0;
            (0.98 - u * 0.10, 0.98, 1.0 - u * 0.05)
        };
        // 同样走 Path：否则每条竖带在液态玻璃下会被各自升级成带高光的玻璃面板，
        // 相邻条带之间就出现截图里那种一条条竖线。
        let bx = x + i as f32 * w / bands;
        let bw = w / bands + 1.0;
        composer.draw(DrawCmd::Path {
            points: vec![(bx, y), (bx + bw, y), (bx + bw, y + h), (bx, y + h)],
            closed: true,
            fill: Some([r, g, b, 1.0]),
            stroke: None,
            strokeWidth: 0.0,
        });
    }
}

/// 地址栏左侧的导航按钮（Win11 布局）：后退/前进/向上/刷新，悬停才出圆角底。
fn nav_button(idx: u8, x: f32, y: f32, glyph: &str, enabled: bool, intent: Intent) {
    let c = currentColorScheme();
    let h = ADDR_H - 8.0;
    let hovered = enabled && super::hover::current() == super::hover::HoverTarget::NavButton(idx);
    if hovered {
        widgets::rrect(x, y + 4.0, 28.0, h, 6.0, c.surfaceContainerHigh);
    }
    widgets::text(glyph, x + 5.0, y + 9.0, 18.0, if enabled { c.onSurface } else { c.outline });
    if enabled {
        widgets::click(x, y + 4.0, 28.0, h, move || dispatch(intent.clone()));
    }
}

/// 地址栏左侧的快捷跳转按钮：主页 / 此电脑，图标沿用侧栏树节点的矢量字形。
fn jump_button(idx: u8, x: f32, glyph: crate::fs::entry::Glyph, intent: Intent) {
    let c = currentColorScheme();
    let h = ADDR_H - 8.0;
    let hovered = super::hover::current() == super::hover::HoverTarget::NavButton(idx);
    if hovered {
        widgets::rrect(x, 4.0, 28.0, h, 6.0, c.surfaceContainerHigh);
    }
    icons::draw_glyph(glyph, x + 6.0, 12.0, 16.0);
    widgets::click(x, 4.0, 28.0, h, move || dispatch(intent.clone()));
}

fn title_bar(w: f32) {
    let c = currentColorScheme();
    // 标题栏整体是一个 Canvas 局部坐标画布，由顶层 Column 定位（零 offset）。
    Canvas(Modifier::new().size(w, TITLE_H), |_| {
        // Win11：标题栏底色与命令栏一致，活动标签与命令栏连成一体、仅靠顶部圆角区分。
        widgets::rect(0.0, 0.0, w, TITLE_H, c.surfaceContainerLow);

        let tabs = state::peek(|m| m.tabs.iter().map(|tab| (tab.title(), tab.path.clone())).collect::<Vec<_>>());
        let active = state::active_index();
        let tab_x = 8.0;
        let tab_w = 200.0;
        for (i, (title, path)) in tabs.iter().enumerate() {
            let tx = tab_x + i as f32 * tab_w;
            if tx + tab_w > w - 132.0 { break; }
            if i == active {
                // 活动标签：仅上方两角圆角、底部与命令栏同色无缝衔接（Win11 观感）。
                widgets::rrect(tx, 4.0, tab_w - 4.0, TITLE_H - 2.0, 8.0, c.surface);
                widgets::rect(tx, TITLE_H - 8.0, tab_w - 4.0, 8.0, c.surface);
                widgets::rect(tx + 8.0, TITLE_H - 3.0, tab_w - 20.0, 3.0, c.primary);
            }
            let label: String = title.chars().take(14).collect();
            // 标签页图标与视图同一套（真实图标优先、矢量文件夹回退），只是缩小。
            // 行中心 y=TITLE_H/2=20：图标 16 → y=12，文字 12 → y=14，与面包屑同口径。
            icons::entry_icon_for_path(path, true, tx + 12.0, 12.0, 16.0);
            widgets::text(&label, tx + 32.0, 14.0, 12.0, if i == active { c.onSurface } else { c.onSurfaceVariant });
            let idx = i;
            widgets::click(tx, 2.0, tab_w - 26.0, TITLE_H - 4.0, move || {
                dispatch(Intent::ActivateTab(idx));
            });
            widgets::text("×", tx + tab_w - 22.0, 13.0, 15.0, c.onSurfaceVariant);
            widgets::click(tx + tab_w - 26.0, 2.0, 24.0, TITLE_H - 4.0, move || {
                dispatch(Intent::CloseTab(idx));
            });
        }
        let new_tab_x = tab_x + tabs.len() as f32 * tab_w;
        widgets::rrect(new_tab_x, 6.0, 28.0, 28.0, 6.0, c.surfaceContainerHigh);
        widgets::text("+", new_tab_x + 6.0, 12.0, 18.0, c.onSurface);
        widgets::click(new_tab_x, 2.0, 30.0, TITLE_H - 4.0,
            || dispatch(Intent::NewTab(None)));
        let more_x = new_tab_x + 32.0;
        widgets::text("▾", more_x + 2.0, 14.0, 14.0, c.onSurfaceVariant);
        widgets::click(more_x, 2.0, 24.0, TITLE_H - 4.0, move || {
            menu::open_toolbar(menu::ToolbarMenu::Theme, more_x, TITLE_H);
        });
    });

    // 窗口按钮组：LayoutBox 把按钮组对齐到标题栏右端（右留白 24），无需 offset；
    // 按钮自身由 Row + SpacedBy 排布，不写绝对坐标。总宽 28×3+18×2=120，
    // 落在 [w-144, w-24]，与 titlebar_background 拖动排除区一致。
    LayoutBox(Modifier::new().size(w - 24.0, TITLE_H), Alignment::TopEnd, |scope| {
        scope.Item(Modifier::new().size(120.0, TITLE_H), || {
            Row(
                Modifier::new().size(120.0, TITLE_H),
                HorizontalArrangement::spacedBy(18.0),
                VerticalAlignment::CenterVertically,
                |scope| {
                    scope.Item(Modifier::new().size(28.0, 28.0), || {
                        IconButton(
                            Modifier::new().size(28.0, 28.0).click(|| dispatch(Intent::MinimizeWindow)),
                            String::new(), true, src(),
                        );
                        icons::window_minimize_icon(
                            0.0, 0.0, 28.0, currentColorScheme().onSurfaceVariant,
                        );
                    });
                    scope.Item(Modifier::new().size(28.0, 28.0), || {
                        // 最大化/还原用矢量描边：`□` 字形在部分字体下渲染成同心双框，
                        // 最大化后看起来像叠放的 2 个正方形；按真实最大化状态切换两态。
                        let maximized = state::window_maximized();
                        IconButton(
                            Modifier::new().size(28.0, 28.0).click(|| dispatch(Intent::ToggleMaximize)),
                            String::new(), true, src(),
                        );
                        icons::window_maximize_icon(
                            0.0, 0.0, 28.0, maximized, currentColorScheme().onSurfaceVariant,
                        );
                    });
                    scope.Item(Modifier::new().size(28.0, 28.0), || {
                        IconButton(
                            Modifier::new().size(28.0, 28.0).click(|| dispatch(Intent::CloseWindow)),
                            String::new(), true, src(),
                        );
                        icons::window_close_icon(
                            0.0, 0.0, 28.0, currentColorScheme().onSurfaceVariant,
                        );
                    });
                },
            );
        });
    });
}

/// 命令栏按钮序号到矩形的映射，绘制与 hover 命中共用，避免两处漂移。
/// 0=新建，1..6=剪切/复制/粘贴/重命名/共享/删除（横向图标+文字），
/// 7..10=详细信息/筛选器/查看/排序（纯图标次要按钮，右对齐紧凑排列）。
fn command_rect(index: usize, w: f32) -> (f32, f32, f32, f32) {
    // 局部坐标（y 从 0 起），由 Column 的 Item 施加布局偏移。
    let y = 3.0;
    let h = 40.0;
    if index == 0 {
        (8.0, y, 76.0, h)
    } else if index <= 6 {
        (88.0 + (index - 1) as f32 * 76.0, y, 72.0, h)
    } else {
        (w - 50.0 - (index - 7) as f32 * 44.0, y, 40.0, h)
    }
}

/// 命令栏按钮命中（全局坐标）；返回按钮序号。
pub fn command_hit(x: f32, y: f32, w: f32) -> Option<usize> {
    // 命令栏由 Column 摆在全局 y = TITLE_H + ADDR_H；command_rect 返回局部坐标。
    let (ox, oy) = (0.0, TITLE_H + ADDR_H);
    let (x, y) = (x - ox, y - oy);
    if y < 3.0 || y > 3.0 + 40.0 {
        return None;
    }
    (0..11).find(|&i| {
        let (bx, by, bw, bh) = command_rect(i, w);
        x >= bx && x <= bx + bw && y >= by && y <= by + bh
    })
}

fn command_bar(w: f32) {
    // 局部坐标（y=0），由 Column 的 Item 摆到 TITLE_H + ADDR_H；菜单浮层用全局坐标。
    let menu_y = TITLE_H + ADDR_H + CMD_H;
    let c = currentColorScheme();
    let hover = remember(|| mutableStateOf(0u32));
    Canvas(Modifier::new().size(w, CMD_H), |_| {
        widgets::rect(0.0, 0.0, w, CMD_H, c.surface);

        let (nx, ny, nw, nh) = command_rect(0, w);
        widgets::command_button(nx, ny, nw, nh, "＋", &t("新建"), true, 0, hover, move || {
            menu::open_toolbar(menu::ToolbarMenu::New, nx, menu_y);
        });
        let has_selection = state::selected_paths().len() > 0;
        let has_clipboard = state::has_clipboard();
        let left: [(&str, String, Intent, bool); 6] = [
            ("✂", t("剪切"), Intent::CopySelection { cut: true }, has_selection),
            ("⧉", t("复制"), Intent::CopySelection { cut: false }, has_selection),
            ("▣", t("粘贴"), Intent::Paste, has_clipboard),
            ("✎", t("重命名"), Intent::RenameFocused, has_selection),
            ("⇪", t("共享"), Intent::Reveal(None), has_selection),
            ("✕", t("删除"), Intent::Delete { permanent: false }, has_selection),
        ];
        for (i, (glyph, label, intent, enabled)) in left.into_iter().enumerate() {
            let (bx, by, bw, bh) = command_rect(i + 1, w);
            widgets::command_button(bx, by, bw, bh, glyph, &label, enabled, i + 1, hover, move || {
                dispatch(intent.clone());
            });
        }

        // 次要按钮对齐 Win11：只画图标（空 label），紧凑右对齐，菜单仍从按钮左缘弹出。
        let right: [(&str, menu::ToolbarMenu); 4] = [
            ("☰", menu::ToolbarMenu::Details),
            ("⌕", menu::ToolbarMenu::Filter),
            ("▦", menu::ToolbarMenu::View),
            ("↕", menu::ToolbarMenu::Sort),
        ];
        for (i, (glyph, kind)) in right.into_iter().enumerate() {
            let (bx, by, bw, bh) = command_rect(i + 7, w);
            widgets::command_button(bx, by, bw, bh, glyph, "", true, i + 7, hover, move || {
                menu::open_toolbar(kind, bx, menu_y);
            });
        }
    });
}

/// 单行省略：宽度超过 `max_w` 时末尾加省略号（对齐 dev-o 的 clip_text）。
fn clip_label(s: &str, max_w: f32, size: f32) -> String {
    if list::text_width(s, size) <= max_w {
        return s.to_string();
    }
    let ell = list::text_width("…", size);
    let mut out = String::new();
    for ch in s.chars() {
        let cw = list::text_width(&ch.to_string(), size);
        if list::text_width(&out, size) + cw + ell > max_w {
            break;
        }
        out.push(ch);
    }
    format!("{out}…")
}

fn breadcrumb(w: f32) {
    // 局部坐标（y=0），由 Column 的 Item 摆到 TITLE_H；菜单浮层用全局坐标。
    // 整条地址栏由 LayoutBox 叠放：Canvas 承载自绘，Row 承载输入控件，零 offset。
    let c = currentColorScheme();
    let path = state::peek(|m| m.tab().path.clone());
    let crumbs = places::breadcrumbs(&path);
    let n = crumbs.len();

    let search_focus = remember(|| mutableStateOf(0usize));
    let search_field = remember(|| InputFieldState::new(state::search_state(), search_focus, 2));
    if state::take_field_focus(state::Field::Search) {
        search_field.focus();
        search_field.selectAll();
    }
    super::input::set_text_edit(search_field.isFocused());
    let sw = 220.0f32.min(w * 0.32);
    let sx = w - sw - 16.0;
    let sh = ADDR_H - 12.0;
    let addr_x = 200.0;
    let addr_w = (sx - addr_x - 14.0).max(0.0);
    let addr_edit = state::address_edit();
    let menu_open = state::menu_snapshot().open;

    LayoutBox(Modifier::new().size(w, ADDR_H), Alignment::TopStart, |scope| {
        // 自绘层：导航按钮 + 胶囊 + 面包屑 + 空白点击 + 菜单打开时的搜索框外观。
        scope.Item(Modifier::new().size(w, ADDR_H), || {
            Canvas(Modifier::new().size(w, ADDR_H), |_| {
                nav_button(0, 6.0, 0.0, icons::BACK, state::can_back(), Intent::Back);
                nav_button(1, 36.0, 0.0, icons::FORWARD, state::can_forward(), Intent::Forward);
                nav_button(2, 66.0, 0.0, icons::UP, true, Intent::Up);
                nav_button(3, 96.0, 0.0, icons::REFRESH, true, Intent::Refresh);
                widgets::rect(124.0, 10.0, 1.0, ADDR_H - 20.0, c.outlineVariant);
                jump_button(4, 130.0, crate::fs::entry::Glyph::Home,
                    Intent::Navigate(places::home_path()));
                jump_button(5, 160.0, crate::fs::entry::Glyph::Computer,
                    Intent::Navigate(PathBuf::from(places::THIS_PC)));
                let cap_x = 194.0;
                widgets::rrect(cap_x, 4.0, w - cap_x - 10.0, ADDR_H - 8.0, 8.0, c.surfaceContainerLow);

                if addr_edit || menu_open {
                    return;
                }
                let mut x = 206.0;
                // 胶囊中心 y=20：图标 16 → y=12，正文 13 → y=13.5，分隔符 14 → y=13。
                if path == places::home_path() {
                    icons::draw_glyph(crate::fs::entry::Glyph::Home, x, 12.0, 16.0);
                } else {
                    icons::entry_icon_for_path(&path, true, x, 12.0, 16.0);
                }
                x += 20.0;

                const SEP: f32 = 13.0;
                const MAX_LABEL: f32 = 320.0;
                let body = 13.0f32;
                let w_of = |l: &str| (list::text_width(l, body) + 10.0).min(MAX_LABEL);
                let avail = (sx - 8.0 - x).max(60.0);
                let total: f32 = crumbs.iter().map(|(l, _)| w_of(l)).sum::<f32>()
                    + n.saturating_sub(1) as f32 * SEP;
                let mut first = 0usize;
                if total > avail && n > 1 {
                    let budget = (avail - 30.0 - SEP).max(w_of(&crumbs[n - 1].0));
                    let mut used = 0.0f32;
                    let mut k = n;
                    for i in (0..n).rev() {
                        let add = w_of(&crumbs[i].0) + if i == n - 1 { 0.0 } else { SEP };
                        if used + add > budget { break; }
                        used += add;
                        k = i;
                    }
                    first = k.min(n - 1);
                }
                let hidden: Vec<(String, PathBuf)> = crumbs[..first].to_vec();
                let visible: Vec<(String, PathBuf)> = crumbs[first..].to_vec();
                let vis_n = visible.len();

                if !hidden.is_empty() {
                    widgets::text("…", x, 13.5, 13.0, c.onSurfaceVariant);
                    let section = hidden.iter().map(|(l, p)| {
                        menu::MItem::new(&clip_label(l, 280.0, body), menu::MenuAction::Navigate(p.clone()))
                    }).collect::<Vec<_>>();
                    widgets::click(x - 4.0, 4.0, 26.0, ADDR_H - 8.0, move || {
                        menu::open_at((x - 4.0, TITLE_H + ADDR_H), vec![section.clone()]);
                    });
                    x += 30.0;
                    widgets::text("›", x, 13.0, 14.0, c.onSurfaceVariant);
                    x += SEP;
                }
                for (i, (label, target)) in visible.into_iter().enumerate() {
                    let last = i + 1 == vis_n;
                    let fg = if last { c.onSurface } else { c.onSurfaceVariant };
                    let tw = w_of(&label);
                    let shown = clip_label(&label, MAX_LABEL, body);
                    widgets::text(&shown, x, 13.5, body, fg);
                    if !last {
                        widgets::click(x - 4.0, 4.0, tw, ADDR_H - 8.0, move || {
                            dispatch(Intent::Navigate(target.clone()));
                        });
                        x += tw;
                        widgets::text("›", x, 13.0, 14.0, c.onSurfaceVariant);
                        x += SEP;
                    }
                }
                let blank_w = (sx - 8.0 - x).max(0.0);
                if blank_w > 0.0 {
                    widgets::click(x, 2.0, blank_w, ADDR_H - 4.0, || {
                        dispatch(Intent::BeginAddress);
                    });
                }
            });
        });

        // 控件层：地址编辑输入框 + 搜索框，靠 Row 的 End/Start 排列与占位定位，零 offset。
        scope.Item(Modifier::new().size(w, ADDR_H), || {
            Row(Modifier::new().size(w, ADDR_H), HorizontalArrangement::Start,
                VerticalAlignment::CenterVertically, |scope| {
                // 导航按钮 + 主页/此电脑跳转占位（起点 x=6）。
                scope.Item(Modifier::new().width(addr_x), || {});
                // 地址输入区：占满到搜索框左侧，与搜索框共用同一行垂直居中。
                scope.Item(Modifier::new().width(addr_w), || {
                    Row(Modifier::new().size(addr_w, ADDR_H), HorizontalArrangement::Start,
                        VerticalAlignment::CenterVertically, |scope| {
                        scope.Item(Modifier::new().size(addr_w, sh), || {
                            if addr_edit {
                                let addr_focus = remember(|| mutableStateOf(0usize));
                                let addr_field = remember(|| InputFieldState::new(state::address_state(), addr_focus, 4));
                                if state::take_field_focus(state::Field::Address) {
                                    addr_field.focus();
                                    // Ctrl+L / Ctrl+D / 点地址栏：全选整条路径，输入新路径直接替换。
                                    addr_field.selectAll();
                                }
                                InputField(Modifier::new().size(addr_w, sh),
                                    addr_field, String::new(), String::new(), false);
                            }
                        });
                    });
                });
                // 搜索框 + 右侧 16 留白。
                scope.Item(Modifier::new().width(sw + 16.0), || {
                    Row(Modifier::new().size(sw + 16.0, ADDR_H), HorizontalArrangement::End,
                        VerticalAlignment::CenterVertically, |scope| {
                        scope.Item(Modifier::new().size(sw, sh), || {
                            if menu_open {
                                widgets::rrect(0.0, 0.0, sw, sh, 8.0, c.surfaceVariant);
                                widgets::text(icons::SEARCH, 16.0, (sh - 20.0) / 2.0, 20.0, c.onSurfaceVariant);
                                widgets::text(&t("搜索"), 44.0, (sh - 12.0) / 2.0, 12.0, c.onSurfaceVariant);
                            } else {
                                SearchInput(Modifier::new().size(sw, sh), search_field, t("搜索"));
                            }
                        });
                        scope.Item(Modifier::new().width(16.0), || {});
                    });
                });
            });
        });
    });
}

struct NavRow {
    label: String,
    path: PathBuf,
    depth: usize,
    expandable: bool,
    section: bool,
}

/// 侧栏子节点：跟随「显示隐藏文件」开关，不再固定过滤点目录。
fn nav_children(path: &std::path::Path) -> Vec<(String, PathBuf)> {
    let show_hidden = state::peek(|m| m.show_hidden);
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(path) else { return out };
    for de in rd.flatten() {
        let p = de.path();
        // file_type() 不追加 stat；符号链接目录才回退 is_dir() 追链接。
        let Ok(ft) = de.file_type() else { continue };
        if !ft.is_dir() && !(ft.is_symlink() && p.is_dir()) { continue; }
        let Some(name) = p.file_name() else { continue };
        let name = name.to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') { continue; }
        out.push((name, p));
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

/// 递归展开侧栏树：只有展开过的节点才继续读目录， ancestors 防止符号链接成环。
/// 每个目录只读一次，展开态判定与子行共用同一份 children。
fn push_tree_rows(
    rows: &mut Vec<NavRow>,
    parent: &std::path::Path,
    depth: usize,
    ancestors: &mut Vec<PathBuf>,
) {
    push_tree_children(rows, parent, &nav_children(parent), depth, ancestors);
}

fn push_tree_children(
    rows: &mut Vec<NavRow>,
    parent: &Path,
    children: &[(String, PathBuf)],
    depth: usize,
    ancestors: &mut Vec<PathBuf>,
) {
    const MAX_DEPTH: usize = 12;
    if depth > MAX_DEPTH
        || ancestors.iter().any(|p| p == parent)
        || !state::tree_is_expanded(parent)
    {
        return;
    }
    ancestors.push(parent.to_path_buf());
    for (name, child) in children {
        let grandchildren = nav_children(child);
        let expandable = !grandchildren.is_empty();
        rows.push(NavRow { label: name.clone(), path: child.clone(), depth, expandable, section: false });
        if expandable {
            push_tree_children(rows, child, &grandchildren, depth + 1, ancestors);
        }
    }
    ancestors.pop();
}

fn nav_rows() -> Vec<NavRow> {
    let mut rows = Vec::new();
    rows.push(NavRow { label: t("主页"), path: places::home_path(), depth: 0, expandable: false, section: false });
    rows.push(NavRow {
        label: t("回收站"),
        path: PathBuf::from(places::TRASH_VIRTUAL),
        depth: 0,
        expandable: false,
        section: false,
    });
    rows.push(NavRow { label: t("快速访问"), path: PathBuf::new(), depth: 0, expandable: false, section: true });
    let labels = [t("桌面"), t("下载"), t("文档"), t("图片"), t("音乐"), t("视频")];
    for ((_, path), label) in places::quick_access().into_iter().zip(labels) {
        let children = nav_children(&path);
        let expandable = !children.is_empty();
        rows.push(NavRow { label, path: path.clone(), depth: 1, expandable, section: false });
        push_tree_children(&mut rows, &path, &children, 2, &mut Vec::new());
    }
    rows.push(NavRow { label: t("此电脑"), path: PathBuf::new(), depth: 0, expandable: false, section: true });
    for vol in places::volumes() {
        let label = if vol.label.is_empty() {
            vol.letter.map(|c| format!("{c}:")).unwrap_or_else(|| vol.root.to_string_lossy().into_owned())
        } else {
            vol.label
        };
        let children = nav_children(&vol.root);
        let expandable = !children.is_empty();
        rows.push(NavRow { label, path: vol.root.clone(), depth: 1, expandable, section: false });
        push_tree_children(&mut rows, &vol.root, &children, 2, &mut Vec::new());
    }
    rows
}

/// 导航树缓存：侧栏绘制、拖放命中、滚动条命中每帧都取树行，
/// 不缓存的话每帧都要同步 read_dir（目录多或挂载慢时一帧阻塞上秒）。
/// 失效条件：模型 stamp 变化（导航/展开折叠/新建删除都会 touch）、隐藏开关、展开集合变化。
struct NavCache {
    stamp: u64,
    show_hidden: bool,
    expanded: HashSet<PathBuf>,
    rows: Rc<Vec<NavRow>>,
}

static NAV_ROWS_CACHE: state::MainLazy<RefCell<Option<NavCache>>> =
    state::MainLazy::new(|| RefCell::new(None));

fn cached_nav_rows() -> Rc<Vec<NavRow>> {
    // 先在缓存借用之外取键，锁内只做比较与写回（遵守 MainCell 嵌套借用边界）。
    let (stamp, show_hidden, expanded) =
        state::peek(|m| (m.stamp, m.show_hidden, m.tab().tree_expanded.clone()));
    if let Some(rows) = NAV_ROWS_CACHE.with(|c| {
        c.borrow().as_ref().filter(|cache| {
            cache.stamp == stamp && cache.show_hidden == show_hidden && cache.expanded == expanded
        }).map(|cache| Rc::clone(&cache.rows))
    }) {
        return rows;
    }
    let rows = Rc::new(nav_rows());
    NAV_ROWS_CACHE.with(|c| {
        *c.borrow_mut() = Some(NavCache { stamp, show_hidden, expanded, rows: Rc::clone(&rows) });
    });
    rows
}

/// 侧栏树可见行命中（全局坐标）：返回 `rows` 中的可见行序号（含滚动偏移）。
/// 纯几何计算，不重建导航树；分组标题行即使命中也无高亮绘制。
pub fn sidebar_row_hit(x: f32, y: f32, sw: f32, pane_y: f32, pane_h: f32) -> Option<usize> {
    if x < 0.0 || x >= sw || y < pane_y + 6.0 {
        return None;
    }
    let row_h = 31.0f32;
    let max = ((pane_h - 8.0) / row_h).floor().max(0.0) as usize;
    if max == 0 {
        return None;
    }
    let i = ((y - pane_y - 6.0) / row_h).floor().max(0.0) as usize;
    if i >= max {
        return None;
    }
    Some(SIDEBAR_SCROLL.with(|s| s.get()) + i)
}

fn sidebar(y: f32, h: f32) {
    let c = currentColorScheme();
    let sw = sidebar_width(state::viewport().0);
    Canvas(Modifier::new().size(sw, h), |_| {
        widgets::rect(0.0, y, sw, h, c.surfaceVariant);
        let current = state::peek(|m| m.tab().path.clone());
        let rows = cached_nav_rows();
        let total = rows.len();
        let row_h = 31.0f32;
        let max = ((h - 8.0) / row_h).floor().max(0.0) as usize;
        let skip = SIDEBAR_SCROLL.with(|s| s.get()).min(total.saturating_sub(max));
        let hover = super::hover::current();
        for (i, row) in rows.iter().skip(skip).take(max).enumerate() {
            let ry = y + 6.0 + i as f32 * row_h;
            if row.section {
                widgets::text(&row.label, 14.0, ry + 4.0, 12.0, c.onSurfaceVariant);
                continue;
            }
            let is_current = current == row.path;
            let is_hover = hover == super::hover::HoverTarget::TreeRow(skip + i);
            let indent = 14.0 + row.depth as f32 * 14.0;
            if is_current {
                // Win11：侧栏选中是圆角柔和高亮，无左侧粗色条。
                widgets::rrect(6.0, ry, sw - 12.0, row_h - 2.0, 6.0, c.primaryContainer);
            } else if is_hover {
                widgets::rrect(6.0, ry, sw - 12.0, row_h - 2.0, 6.0, c.surfaceContainerHigh);
            }
            if row.expandable {
                let arrow = if state::tree_is_expanded(&row.path) { "⌄" } else { "›" };
                widgets::text(arrow, indent - 8.0, ry + 4.0, 12.0, c.onSurfaceVariant);
                let p = row.path.clone();
                widgets::click(indent - 10.0, ry, 18.0, row_h - 2.0, move || {
                    dispatch(Intent::ToggleTree(p.clone()));
                });
            }
            icons::nav_icon(&row.path, indent + 8.0, ry + 3.0, 14.0);
            widgets::text(&row.label, indent + 28.0, ry + 4.0, 12.0, c.onSurface);
            let target = row.path.clone();
            widgets::click(indent + 8.0, ry, sw - indent - 14.0, row_h - 2.0, move || {
                focus::claim(focus::SIDEBAR_TREE, focus::FocusKind::Tree, |_| false);
                dispatch(Intent::Navigate(target.clone()));
            });
        }
        if total > max && max > 0 {
            let track_h = h - 12.0;
            let thumb_h = (max as f32 / total as f32 * track_h).max(18.0);
            let range = total - max;
            let active = hover == super::hover::HoverTarget::Scrollbar(1);
            widgets::thin_scrollbar(sw - 2.0, y + 6.0, track_h, thumb_h, range, skip, active);
        }
    });
}

/// 侧栏 pane 的 `(y, h)`，供宿主事件组件换算滚动条命中区。
pub fn sidebar_pane(vh: f32) -> (f32, f32) {
    let y = TITLE_H + CMD_H + ADDR_H;
    (y, (vh - y - STATUS_H).max(0.0))
}

/// 侧栏滚动条命中（全局坐标）：`sw` 为侧栏宽度，滑块/轨道交互复用 rustmp 控件层。
pub fn sidebar_scrollbar_hit(
    x: f32,
    y: f32,
    sw: f32,
    pane_y: f32,
    pane_h: f32,
) -> Option<crate::ui::ScrollDrag> {
    let rows = cached_nav_rows();
    let total = rows.len();
    let row_h = 31.0f32;
    let max = ((pane_h - 8.0) / row_h).floor().max(0.0) as usize;
    if total <= max || max == 0 {
        return None;
    }
    let track_h = pane_h - 12.0;
    let thumb_h = (max as f32 / total as f32 * track_h).max(18.0);
    let range = total - max;
    let skip = SIDEBAR_SCROLL.with(|s| s.get()).min(range);
    // 悬停加粗到 8px 后轨道左缘为 sw-10，命中区覆盖静止与加粗两种宽度。
    if x < sw - 11.0 || x > sw + 2.0 {
        return None;
    }
    rustmp::material3::scrollbar::scrollbarHit(y, pane_y + 6.0, track_h, thumb_h, range, skip)
}

/// 拖动侧栏滚动条时设置滚动位置；与滚轮一样触发重组。
pub fn set_sidebar_scroll_from_drag(value: usize) {
    let changed = SIDEBAR_SCROLL.with(|s| {
        let changed = s.get() != value;
        s.set(value);
        changed
    });
    if changed {
        state::bump();
    }
}

fn status_bar(w: f32) {
    // 局部坐标（y=0），由顶层 Column 的 Item 摆到 vh - STATUS_H。
    let c = currentColorScheme();
    Canvas(Modifier::new().size(w, STATUS_H), |_| {
        widgets::rect(0.0, 0.0, w, STATUS_H, c.surfaceContainerLow);
        // 直接复用目标版本同一套文案计算，避免各写一份导致措辞/顺序漂移。
        let left = state::status_text();
        let selection = state::selection_text();
        let space = state::space_text();
        widgets::text(&left, 12.0, 6.0, 11.0, c.onSurfaceVariant);

        let sel_w = selection.chars().count() as f32 * 6.4;
        if !selection.is_empty() {
            widgets::text(&selection, w - sel_w - 270.0, 6.0, 11.0, c.onSurface);
        }
        if !space.is_empty() {
            // 磁盘小图标：目标截图里状态栏右侧有 20×8 的磁盘线框。
            widgets::rrect(w - space.chars().count() as f32 * 6.4 - 46.0, 9.0, 20.0, 9.0, 2.0,
                [0.0, 0.0, 0.0, 0.0]);
            widgets::rect(w - space.chars().count() as f32 * 6.4 - 46.0, 9.0, 20.0, 9.0, c.onSurfaceVariant);
            widgets::text(&space, w - space.chars().count() as f32 * 6.4 - 16.0, 6.0, 11.0,
                c.onSurfaceVariant);
        }
    });
}

/// 主体行：侧栏 / 文件列表 / 预览三栏水平排列，列表区用 `weight` 占满剩余宽度，
/// 定位由 `Row`/`RowScope` 承担，各栏内部仍以局部坐标绘制。
fn main_row(vw: f32, pane_h: f32, sw: f32, pw: f32, preview_on: bool) {
    // 列表宽度命中/自绘共用同一真源，与 Row 的 weight 分配结果一致。
    let list_w = (vw - sw - pw).max(200.0);
    Row(
        Modifier::new().size(vw, pane_h),
        HorizontalArrangement::Start,
        VerticalAlignment::Top,
        |scope| {
            scope.Item(Modifier::new().width(sw), || sidebar(0.0, pane_h));
            scope.Item(Modifier::new().weight(1.0), || {
                let error = state::error_text();
                let list_h = if error.is_some() { (pane_h - 26.0).max(0.0) } else { pane_h };
                Column(
                    Modifier::new().size(list_w, pane_h),
                    VerticalArrangement::Top,
                    HorizontalAlignment::Start,
                    |scope| {
                        if let Some(msg) = &error {
                            scope.Item(Modifier::new().height(26.0), || {
                                Canvas(Modifier::new().size(list_w, 26.0), |_| {
                                    widgets::rect(0.0, 0.0, list_w, 26.0, [0.99, 0.91, 0.91, 1.0]);
                                    widgets::text("!", 12.0, 5.0, 14.0, [0.62, 0.14, 0.17, 1.0]);
                                    widgets::text(msg, 32.0, 6.0, 11.0, [0.62, 0.14, 0.17, 1.0]);
                                });
                            });
                        }
                        scope.Item(Modifier::new().weight(1.0), || {
                            Canvas(Modifier::new().size(list_w, list_h), |_| {
                                list_gradient(0.0, 0.0, list_w, list_h);
                                list::draw(0.0, 0.0, list_w, list_h);
                                list::draw_rename_overlay(0.0, 0.0, list_w, list_h);
                                list::draw_marquee(0.0, 0.0);
                                list::draw_drag_ghost(0.0, 0.0);
                            });
                        });
                    },
                );
            });
            if preview_on {
                scope.Item(Modifier::new().width(pw), || {
                    Canvas(Modifier::new().size(pw, pane_h), |_| {
                        preview::draw_pane(0.0, 0.0, pw, pane_h);
                    });
                });
            }
        },
    );
    // SplitRow 视觉是一根 1px 细线，命中区在 main.rs 里按 ±4px 处理。
    let c = currentColorScheme();
    Canvas(Modifier::new().size(vw, pane_h), |_| {
        widgets::rect(sw - 1.0, 0.0, 1.0, pane_h, c.outline);
        if preview_on {
            widgets::rect(sw + list_w - 1.0, 0.0, 1.0, pane_h, c.outline);
        }
    });
}

pub fn Shell() {
    let _ = state::revision_state().get();
    let (vw, vh) = state::viewport_state().get();
    let _ = state::dark_state().get();
    let _ = state::theme_state().get();
    let _ = rustmp::material3::prelude::liquidGlassState().get();
    let _ = crate::i18n::lang_state().get();
    Canvas(Modifier::new().size(vw, vh), |_| gradient_background(vw, vh));

    let pane_y = TITLE_H + CMD_H + ADDR_H;
    let pane_h = (vh - pane_y - STATUS_H).max(0.0);
    let preview_on = state::peek(|m| m.show_preview);
    let sw = sidebar_width(vw);
    let pw = if preview_on { preview_width(vw) } else { 0.0 };

    // 整窗骨架用 Jetpack Compose 风格 Column/Row + ColumnScope 声明式排列：
    // 主体区用 weight 占满剩余高度，各栏内部用局部坐标绘制，由 Column/Row 施加布局偏移。
    Column(
        Modifier::new().size(vw, vh),
        VerticalArrangement::Top,
        HorizontalAlignment::Start,
        |scope| {
            scope.Item(Modifier::new().height(TITLE_H), || title_bar(vw));
            scope.Item(Modifier::new().height(ADDR_H), || breadcrumb(vw));
            scope.Item(Modifier::new().height(CMD_H), || command_bar(vw));
            scope.Item(Modifier::new().weight(1.0), || {
                main_row(vw, pane_h, sw, pw, preview_on)
            });
            scope.Item(Modifier::new().height(STATUS_H), || status_bar(vw));
        },
    );

    menu::draw();
    dialogs::draw_all();
    preview::quick_look();
    // 最后登记全局键盘处理器：dispatchKey 逆序分发，让它先于框架输入框的处理器，
    // 从而 Ctrl+T/F/L 等组合键不会被正在编辑的输入框当成普通字符吞掉。
    super::input::install_shortcuts();
    let _ = ViewMode::LargeIcons;
}

#[cfg(test)]
mod breadcrumb_tests {
    use super::clip_label;
    use crate::ui::list::text_width;

    #[test]
    fn clip_label_keeps_short_text_and_ellipsizes_long_text() {
        assert_eq!(clip_label("usr", 100.0, 13.0), "usr");
        let long = clip_label("易生标准营销单格式测试_20260815最终版", 60.0, 13.0);
        assert!(long.ends_with('…'));
        assert!(text_width(&long, 13.0) <= 60.0 + 0.01);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitter_widths_survive_zero_viewport() {
        // 首帧窗口还没布局时 viewport 可能是 0，clamp 的下界不能大于上界。
        assert!(sidebar_width(0.0).is_finite());
        assert!(preview_width(0.0).is_finite());
        assert!(sidebar_width(120.0).is_finite());
        assert!(preview_width(120.0).is_finite());
        // 正常宽度仍按原比例约束。
        let sw = sidebar_width(1280.0);
        assert!(sw >= 160.0 && sw <= 1280.0 * 0.4);
        let pw = preview_width(1280.0);
        assert!(pw >= 220.0 && pw <= 1280.0 * 0.45);
    }

    #[test]
    fn nav_rows_place_recycle_bin_right_after_home() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let rows = nav_rows();
        assert_eq!(rows[0].label, t("主页"));
        assert_eq!(rows[1].label, t("回收站"));
        assert_eq!(rows[1].path, PathBuf::from(places::TRASH_VIRTUAL));
        assert!(!rows[1].section);
    }

    #[test]
    fn tree_rows_expand_multiple_levels() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!("filemgr-tree-{}", std::process::id()));
        let child = root.join("level1");
        let grandchild = child.join("level2");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&grandchild).unwrap();
        crate::state::with_model(|m| {
            m.tab_mut().tree_expanded.insert(root.clone());
            m.tab_mut().tree_expanded.insert(child.clone());
        });
        let mut rows = Vec::new();
        push_tree_rows(&mut rows, &root, 2, &mut Vec::new());
        assert!(rows.iter().any(|r| r.depth == 2 && r.label == "level1"));
        assert!(rows.iter().any(|r| r.depth == 3 && r.label == "level2"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn command_hit_covers_all_buttons_and_right_aligns() {
        let w = 1280.0f32;
        let cy = TITLE_H + ADDR_H + 20.0;
        for i in 0..11 {
            let (bx, _, bw, _) = command_rect(i, w);
            assert_eq!(command_hit(bx + bw / 2.0, cy, w), Some(i), "按钮 {i} 中心应命中");
        }
        // 右侧四个纯图标按钮紧凑右对齐，最右缘贴齐右边距 w-10。
        let (rx, _, rw, _) = command_rect(7, w);
        assert_eq!(rw, 40.0);
        assert_eq!(rx + rw, w - 10.0);
        // 左侧文字按钮与右侧纯图标按钮不重叠。
        let (px, _, pw, _) = command_rect(6, w);
        let (lx, _, _, _) = command_rect(10, w);
        assert!(px + pw < lx);
        assert_eq!(command_hit(10.0, 10.0, w), None);
        assert_eq!(command_hit(10.0, TITLE_H + 5.0, w), None);
    }

    #[test]
    fn nav_buttons_hit_matches_win11_address_bar_layout() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        // 六个按钮在地址栏行左侧：后退/前进/向上/刷新 + 主页/此电脑，与 hover::NavButton 索引一致。
        let addr_cy = TITLE_H + 20.0;
        for idx in 0..4u8 {
            let x = 6.0 + idx as f32 * 30.0 + 14.0;
            assert_eq!(
                crate::ui::hover::hit(x, addr_cy),
                crate::ui::hover::HoverTarget::NavButton(idx),
            );
        }
        for (idx, x) in [(4u8, 144.0), (5u8, 174.0)] {
            assert_eq!(
                crate::ui::hover::hit(x, addr_cy),
                crate::ui::hover::HoverTarget::NavButton(idx),
            );
        }
        // 胶囊地址栏区域不再落在导航按钮命中里。
        assert!(!matches!(
            crate::ui::hover::hit(220.0, addr_cy),
            crate::ui::hover::HoverTarget::NavButton(_),
        ));
    }
}
