//! 右键菜单与下拉菜单：菜单项进 `Model.menu`，由 rustmp 的 DrawCmd + 命中矩形呈现。

use std::path::PathBuf;

use rustmp::material3::prelude::currentColorScheme;

use crate::fs::entry::{Category, SortKey};
use crate::fs::hash::HashKind;
use crate::fs::open_with::OpenWithApp;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, ViewMode};

use super::widgets;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    None,
    Open,
    OpenNewTab,
    OpenWith,
    OpenWithApp(OpenWithApp),
    Copy,
    Cut,
    Paste,
    Delete,
    PermanentDelete,
    EmptyTrash,
    Properties,
    QuickLook,
    Rename,
    NewFolder,
    NewFile,
    Refresh,
    ComputeSize,
    Hash(HashKind),
    CopyPath,
    Reveal,
    Terminal,
    Undo,
    Redo,
    SelectAll,
    ToggleHidden,
    TogglePreview,
    SortBy(SortKey),
    SortAscending(bool),
    Category(Category),
    CloseTab(usize),
    Navigate(PathBuf),
    ViewMode(ViewMode),
    Theme(usize),
    ToggleDark,
    SetLiquidGlass(bool),
    Language(String),
    CopyArchive(PathBuf),
    CopyArchiveTo(PathBuf),
    /// 预览文本选区：把已选文本直接交给 CopyText 意图。
    CopyText(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct MItem {
    pub label: String,
    pub action: MenuAction,
    pub hint: String,
    pub checked: bool,
    pub children: Vec<Vec<MItem>>,
}

impl MItem {
    pub fn new(label: &str, action: MenuAction) -> Self {
        Self {
            label: label.to_string(),
            action,
            hint: String::new(),
            checked: false,
            children: Vec::new(),
        }
    }

    pub fn hint(mut self, hint: &str) -> Self {
        self.hint = hint.to_string();
        self
    }

    pub fn check(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn submenu(mut self, children: Vec<Vec<MItem>>) -> Self {
        self.children = children;
        self
    }
}

pub enum ContextTarget {
    File,
    Blank,
}

#[derive(Clone, Copy)]
pub enum ToolbarMenu {
    New,
    Sort,
    View,
    Filter,
    Details,
    Theme,
}

/// 命令栏下拉：用同一套模型驱动菜单，保证点击都能落到 Intent。
pub fn open_toolbar(kind: ToolbarMenu, x: f32, y: f32) {
    let t = crate::i18n::t;
    let sections = match kind {
        ToolbarMenu::New => vec![vec![
            MItem::new(&t("新建文件夹"), MenuAction::NewFolder),
            MItem::new(&t("新建文本文档"), MenuAction::NewFile),
        ]],
        ToolbarMenu::Sort => {
            let asc = state::sort_spec().asc;
            vec![
                vec![
                    MItem::new(&t("名称"), MenuAction::SortBy(SortKey::Name))
                        .check(state::sort_spec().key == SortKey::Name),
                    MItem::new(&t("修改日期"), MenuAction::SortBy(SortKey::Modified))
                        .check(state::sort_spec().key == SortKey::Modified),
                    MItem::new(&t("类型"), MenuAction::SortBy(SortKey::Type))
                        .check(state::sort_spec().key == SortKey::Type),
                    MItem::new(&t("大小"), MenuAction::SortBy(SortKey::Size))
                        .check(state::sort_spec().key == SortKey::Size),
                ],
                vec![
                    MItem::new(&t("升序"), MenuAction::SortAscending(true)).check(asc),
                    MItem::new(&t("降序"), MenuAction::SortAscending(false)).check(!asc),
                ],
            ]
        }
        ToolbarMenu::View => vec![vec![
            MItem::new(&t("大图标"), MenuAction::ViewMode(ViewMode::LargeIcons)),
            MItem::new(&t("中图标"), MenuAction::ViewMode(ViewMode::MediumIcons)),
            MItem::new(&t("列表"), MenuAction::ViewMode(ViewMode::List)),
            MItem::new(&t("详细信息"), MenuAction::ViewMode(ViewMode::Details)),
        ]],
        ToolbarMenu::Filter => vec![vec![
            MItem::new(&t("全部"), MenuAction::Category(Category::All)),
            MItem::new(&t("文件夹"), MenuAction::Category(Category::Folder)),
            MItem::new(&t("文档"), MenuAction::Category(Category::Document)),
            MItem::new(&t("图片"), MenuAction::Category(Category::Image)),
            MItem::new(&t("音乐"), MenuAction::Category(Category::Music)),
        ]],
        ToolbarMenu::Details => vec![vec![
            MItem::new(&t("隐藏的项目"), MenuAction::ToggleHidden),
            MItem::new(&t("预览窗格"), MenuAction::TogglePreview),
            MItem::new(&t("属性"), MenuAction::Properties),
        ]],
        ToolbarMenu::Theme => {
            let cur = state::theme_state().get();
            let dark = state::dark_state().get();
            // 勾选态跟框架运行时开关走，避免只看外部配置而和画面不同步。
            let glass = rustmp::material3::prelude::liquidGlassState().get();
            let themes = super::theme::THEMES.iter().enumerate()
                .map(|(i, item)| MItem::new(item.0, MenuAction::Theme(i)).check(i == cur))
                .collect();
            vec![
                themes,
                vec![
                    MItem::new(&t("浅色"), MenuAction::ToggleDark).check(!dark),
                    MItem::new(&t("深色"), MenuAction::ToggleDark).check(dark),
                ],
                vec![MItem::new(&t("液态玻璃"), MenuAction::SetLiquidGlass(!glass)).check(glass)],
                vec![
                    MItem::new("简体中文", MenuAction::Language("zh_CN".into()))
                        .check(crate::i18n::current_lang() == "zh_CN"),
                    MItem::new("English", MenuAction::Language("en_US".into()))
                        .check(crate::i18n::current_lang() == "en_US"),
                ],
            ]
        }
    };
    open_at((x, y), sections);
}

const ITEM_H: f32 = 30.0;
const MENU_W: f32 = 248.0;
const EDGE: f32 = 4.0;

/// 菜单总高度：每个分组的项高 + 分隔留白，至少一项高。
fn menu_height(sections: &[Vec<MItem>]) -> f32 {
    sections.iter().map(|s| s.len() as f32 * ITEM_H + 8.0).sum::<f32>().max(ITEM_H)
}

/// 把菜单左上角夹进视口：下方放不下就以指针为底边向上翻转，仍未容下再贴底；
/// 左右夹到窗口内。返回的颜色/绘制与命中都使用该位置，保证菜单项全部可见可点。
fn clamp_menu_pos(x: f32, y: f32, sections: &[Vec<MItem>], vw: f32, vh: f32) -> (f32, f32) {
    let h = menu_height(sections);
    let max_y = (vh - h - EDGE).max(EDGE);
    let py = if y + h > vh - EDGE {
        let flipped = y - h;
        if flipped >= EDGE { flipped } else { max_y }
    } else {
        y
    };
    let px = x.clamp(EDGE, (vw - MENU_W - EDGE).max(EDGE));
    (px, py.clamp(EDGE, max_y))
}

/// 子菜单位置：优先在父菜单右侧展开，右侧空间不足则翻到左侧；垂直方向同样防裁切。
fn clamp_submenu_pos(
    parent: (f32, f32),
    item_y: f32,
    sections: &[Vec<MItem>],
    vw: f32,
    vh: f32,
) -> (f32, f32) {
    let right = parent.0 + MENU_W - 12.0;
    let sx = if right + MENU_W <= vw - EDGE {
        right
    } else {
        parent.0 - MENU_W + 12.0
    };
    let (_, sy) = clamp_menu_pos(sx, item_y, sections, vw, vh);
    (sx.clamp(EDGE, (vw - MENU_W - EDGE).max(EDGE)), sy)
}

fn act(action: MenuAction) {
    let intent = match action {
        MenuAction::None => return,
        MenuAction::Open => Intent::OpenFocused,
        MenuAction::OpenNewTab => {
            let path = state::peek(|m| m.tab().path.clone());
            Intent::OpenInNewTab(path)
        }
        MenuAction::OpenWith => Intent::OpenWith(Vec::new()),
        MenuAction::OpenWithApp(app) => {
            let paths = state::selected_paths();
            Intent::OpenWithApp { paths, app }
        }
        MenuAction::Copy => Intent::CopySelection { cut: false },
        MenuAction::Cut => Intent::CopySelection { cut: true },
        MenuAction::Paste => Intent::Paste,
        MenuAction::Delete => Intent::Delete { permanent: false },
        MenuAction::PermanentDelete => Intent::Delete { permanent: true },
        MenuAction::EmptyTrash => Intent::EmptyTrash,
        MenuAction::Properties => Intent::Properties(None),
        MenuAction::QuickLook => Intent::QuickLook,
        MenuAction::Rename => Intent::RenameFocused,
        MenuAction::NewFolder => Intent::NewFolder,
        MenuAction::NewFile => {
            let name = crate::i18n::t("新建文本文档.txt");
            Intent::NewFile { name }
        }
        MenuAction::Refresh => Intent::Refresh,
        MenuAction::ComputeSize => Intent::ComputeSize(Vec::new()),
        MenuAction::Hash(kind) => Intent::ComputeHash { paths: Vec::new(), kind },
        MenuAction::CopyPath => Intent::CopyPaths(state::selected_paths()),
        MenuAction::Reveal => Intent::Reveal(None),
        MenuAction::Terminal => Intent::OpenTerminal(None),
        MenuAction::Undo => Intent::Undo,
        MenuAction::Redo => Intent::Redo,
        MenuAction::SelectAll => Intent::SelectAll,
        MenuAction::ToggleHidden => Intent::ToggleHidden,
        MenuAction::TogglePreview => Intent::TogglePreview,
        MenuAction::SortBy(k) => Intent::SortBy(k),
        MenuAction::SortAscending(asc) => Intent::SortAscending(asc),
        MenuAction::Category(c) => Intent::SetCategory(c),
        MenuAction::CloseTab(i) => Intent::CloseTab(i),
        MenuAction::Navigate(p) => Intent::Navigate(p),
        MenuAction::ViewMode(m) => Intent::SetViewMode(m),
        MenuAction::Theme(i) => Intent::SetTheme(i),
        MenuAction::ToggleDark => Intent::ToggleDark,
        MenuAction::SetLiquidGlass(on) => Intent::SetLiquidGlass(on),
        MenuAction::Language(l) => Intent::SetLanguage(l),
        MenuAction::CopyArchive(path) => {
            let entries = state::archive_selected_nodes(&path);
            Intent::CopyArchiveSelection { archive: path, entries }
        }
        MenuAction::CopyArchiveTo(path) => {
            let entries = state::archive_selected_nodes(&path);
            Intent::CopyArchiveSelectionTo { archive: path, entries }
        }
        MenuAction::CopyText(text) => Intent::CopyText(text),
    };
    dispatch(intent);
}

pub fn open_at(pos: (f32, f32), sections: Vec<Vec<MItem>>) {
    let pos = clamp_menu_pos(pos.0, pos.1, &sections, state::viewport().0, state::viewport().1);
    dispatch(Intent::OpenMenu { pos, sections });
}

pub fn close() {
    dispatch(Intent::CloseMenu);
}

/// 指针是否落在当前菜单（含子菜单）面板内。
/// 窗口事件层用它避免在 Pressed 阶段关掉菜单，导致菜单项在 Released 阶段收不到点击。
pub fn hit_test(x: f32, y: f32) -> bool {
    let m = state::menu_snapshot();
    if !m.open {
        return false;
    }
    let (mx, my) = m.pos;
    if x >= mx && x <= mx + MENU_W && y >= my && y <= my + menu_height(&m.sections) {
        return true;
    }
    if m.sub_open {
        let (sx, sy) = m.sub_pos;
        if x >= sx && x <= sx + MENU_W && y >= sy && y <= sy + menu_height(&m.sub_sections) {
            return true;
        }
    }
    false
}

pub fn open_context_at(target: ContextTarget) {
    let t = crate::i18n::t;
    let in_trash = state::is_trash(&state::peek(|m| m.tab().path.clone()));
    let sections = match target {
        ContextTarget::File => {
            let targets = state::selected_paths();
            let mut apps = Vec::new();
            if !targets.is_empty() {
                for app in crate::fs::open_with::candidates(&targets).into_iter().take(8) {
                    let label = app.label.clone();
                    apps.push(MItem::new(&label, MenuAction::OpenWithApp(app)));
                }
            }
            apps.push(MItem::new(&t("选择其他应用…"), MenuAction::OpenWith));
            let mut open_with = Vec::new();
            let mut defaults = vec![MItem::new(&t("系统默认程序"), MenuAction::Open)];
            defaults.extend(apps);
            open_with.push(defaults);
            let open_with = MItem::new(&t("打开方式"), MenuAction::OpenWith)
                .submenu(open_with);

            let mut sections = vec![
                vec![
                    MItem::new(&t("打开"), MenuAction::Open).hint("Enter"),
                    open_with,
                    MItem::new(&t("在新建标签中打开"), MenuAction::OpenNewTab),
                    MItem::new(&t("重命名"), MenuAction::Rename).hint("F2"),
                ],
                vec![
                    MItem::new(&t("剪切"), MenuAction::Cut).hint("Ctrl+X"),
                    MItem::new(&t("复制"), MenuAction::Copy).hint("Ctrl+C"),
                    MItem::new(&t("粘贴"), MenuAction::Paste).hint("Ctrl+V"),
                    MItem::new(&t("删除"), MenuAction::Delete).hint("Del"),
                    MItem::new(&t("永久删除"), MenuAction::PermanentDelete).hint("Shift+Del"),
                ],
                vec![
                    MItem::new(&t("快速预览"), MenuAction::QuickLook).hint("空格"),
                    MItem::new(&t("在文件资源管理器中显示"), MenuAction::Reveal),
                    MItem::new(&t("在终端中打开"), MenuAction::Terminal),
                    MItem::new(&t("复制文件路径"), MenuAction::CopyPath),
                    MItem::new(&t("属性"), MenuAction::Properties).hint("Alt+Enter"),
                    MItem::new(&t("计算大小"), MenuAction::ComputeSize),
                    MItem::new(&t("校验和"), MenuAction::None).submenu(vec![vec![
                        MItem::new("MD5", MenuAction::Hash(HashKind::Md5)),
                        MItem::new("SHA-256", MenuAction::Hash(HashKind::Sha256)),
                    ]]),
                ],
            ];
            if in_trash {
                sections.push(vec![MItem::new(&t("清空回收站"), MenuAction::EmptyTrash)]);
            }
            sections
        }
        ContextTarget::Blank => {
            let mut sections = vec![
                vec![MItem::new(&t("清空回收站"), MenuAction::EmptyTrash)],
                vec![
                    MItem::new(&t("刷新"), MenuAction::Refresh).hint("F5"),
                    MItem::new(&t("全选"), MenuAction::SelectAll).hint("Ctrl+A"),
                ],
            ];
            if !in_trash {
                sections[0] = vec![
                    MItem::new(&t("粘贴"), MenuAction::Paste).hint("Ctrl+V"),
                    MItem::new(&t("新建文件夹"), MenuAction::NewFolder),
                    MItem::new(&t("新建文本文档"), MenuAction::NewFile),
                ];
            }
            sections
        }
    };
    open_at(state::last_pointer(), sections);
}

fn panel(sections: Vec<Vec<MItem>>, mx: f32, my: f32) {
    let c = currentColorScheme();
    let (vw, vh) = state::viewport();
    let height = menu_height(&sections);
    widgets::rrect(mx, my, MENU_W, height, 8.0, c.surfaceContainer);
    let mut y = my;
    for section in sections {
        for item in section {
            widgets::rect(mx + 6.0, y + 3.0, MENU_W - 12.0, ITEM_H - 4.0, c.surfaceContainerHigh);
            let label_x = if item.checked {
                widgets::text("✓", mx + 8.0, y + 8.0, 13.0, c.primary);
                mx + 26.0
            } else {
                mx + 18.0
            };
            widgets::text(&item.label, label_x, y + 8.0, 13.0, c.onSurface);
            let hint = if item.hint.is_empty() {
                if item.children.is_empty() { String::new() } else { "›".into() }
            } else {
                item.hint.clone()
            };
            if !hint.is_empty() {
                let hw = hint.chars().count() as f32 * 7.0;
                widgets::text(&hint, mx + MENU_W - hw - 16.0, y + 8.0, 12.0, c.onSurfaceVariant);
            }
            if !item.children.is_empty() {
                let next = item.children.clone();
                let (sx, sy) = clamp_submenu_pos((mx, my), y, &next, vw, vh);
                let open = move || {
                    let next = next.clone();
                    let changed = state::with_model(|m| {
                        let same = m.menu.sub_open
                            && m.menu.sub_pos == (sx, sy)
                            && m.menu.sub_sections == next;
                        if !same {
                            m.menu.sub_open = true;
                            m.menu.sub_pos = (sx, sy);
                            m.menu.sub_sections = next;
                        }
                        !same
                    });
                    // 直接改 model 不会走 dispatch 的 stamp 比较，必须手动 bump 才会重绘子菜单。
                    if changed {
                        state::bump();
                    }
                };
                let open_click = open.clone();
                widgets::click_hover(mx, y, MENU_W, ITEM_H, open, open_click);
            } else {
                let action = item.action.clone();
                widgets::click(mx, y, MENU_W, ITEM_H, move || {
                    act(action.clone());
                    close();
                });
            }
            y += ITEM_H;
        }
        y += 4.0;
        widgets::divider(mx, y - 2.0, MENU_W);
    }
}

/// 画当前菜单；子菜单叠在父菜单右侧，与截图一致。
pub fn draw() {
    let menu = state::menu_snapshot();
    if !menu.open {
        return;
    }
    panel(menu.sections.clone(), menu.pos.0, menu.pos.1);
    if menu.sub_open && !menu.sub_sections.is_empty() {
        panel(menu.sub_sections.clone(), menu.sub_pos.0, menu.sub_pos.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{self, UI_TEST_LOCK};

    #[test]
    fn menu_hit_test_covers_main_and_submenu() {
        let _guard = UI_TEST_LOCK.lock().unwrap();
        let sections = vec![vec![MItem::new("打开", MenuAction::Open)]];
        let sub = vec![vec![MItem::new("MD5", MenuAction::Hash(crate::fs::hash::HashKind::Md5))]];
        crate::mvi::dispatch(Intent::OpenMenu { pos: (100.0, 80.0), sections });
        assert!(hit_test(150.0, 95.0), "主菜单内应命中");
        assert!(!hit_test(150.0, 300.0), "主菜单外不命中");

        state::with_model(|m| {
            m.menu.sub_open = true;
            m.menu.sub_pos = (340.0, 100.0);
            m.menu.sub_sections = sub;
        });
        assert!(hit_test(400.0, 115.0), "子菜单内应命中");
        assert!(!hit_test(400.0, 300.0), "子菜单外不命中");
        crate::mvi::dispatch(Intent::CloseMenu);
    }

    #[test]
    fn trash_context_menu_offers_empty() {
        let _guard = UI_TEST_LOCK.lock().unwrap();
        state::with_model(|m| {
            m.tab_mut().path = std::path::PathBuf::from(crate::fs::places::TRASH_VIRTUAL);
        });
        open_context_at(ContextTarget::Blank);
        let sections = state::menu_snapshot().sections;
        assert!(sections.iter().flatten().any(|i| i.action == MenuAction::EmptyTrash));
        assert!(!sections.iter().flatten().any(|i| i.action == MenuAction::NewFolder));
        open_context_at(ContextTarget::File);
        let sections = state::menu_snapshot().sections;
        assert!(sections.iter().flatten().any(|i| i.action == MenuAction::EmptyTrash));
        crate::mvi::dispatch(Intent::CloseMenu);
    }

    #[test]
    fn menu_clamps_into_viewport_and_flips_upward() {
        let sections = vec![vec![
            MItem::new("打开", MenuAction::Open),
            MItem::new("重命名", MenuAction::Rename),
        ]];
        let h = menu_height(&sections); // 2*30 + 8 = 68
        let (vw, vh) = (1000.0, 720.0);
        // 指针靠近底部：向上翻转，底边不越过窗口。
        let (x, y) = clamp_menu_pos(600.0, 700.0, &sections, vw, vh);
        assert_eq!(x, 600.0);
        assert!(y + h <= vh - EDGE, "菜单应完整落在窗口内");
        assert_eq!(y, 700.0 - h);
        // 指针靠右：水平夹进窗口。
        let (x, _) = clamp_menu_pos(990.0, 100.0, &sections, vw, vh);
        assert_eq!(x, vw - MENU_W - EDGE);
        // 空间足够时保持原位。
        assert_eq!(clamp_menu_pos(300.0, 100.0, &sections, vw, vh), (300.0, 100.0));
    }

    #[test]
    fn submenu_flips_to_left_near_right_edge() {
        let sub = vec![vec![MItem::new("MD5", MenuAction::Hash(crate::fs::hash::HashKind::Md5))]];
        let (vw, vh) = (1000.0, 720.0);
        let parent = (vw - MENU_W - EDGE, 100.0);
        let (sx, sy) = clamp_submenu_pos(parent, 130.0, &sub, vw, vh);
        assert!(sx + MENU_W <= vw - EDGE, "子菜单应完整落在窗口内");
        assert!(sx < parent.0, "右侧不足时翻到父菜单左侧");
        assert_eq!(sy, 130.0);
    }
}
