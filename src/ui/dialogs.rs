//! 对话框层：属性、冲突、永久删除确认、进度与 Toast。
//!
//! 模态对话框用 compose 的 `DialogWithTitle`：桌面端由框架开原生窗口，
//! 标题栏拖动和关闭按钮都由框架提供；非模态进度浮层继续用 `DialogEx`。

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use compose::layout::{
    Alignment, Arrangement, Box, Canvas, Clickable, Column, CrossAxisAlignment, DrawBuilder,
    Modifier, Policy, Row, Spacer, add_node, dispatch_click_at, last_pointer_global,
    node_abs_rect, with_content_scope,
};
use compose::material::{IconName, glass_spec, icon, theme_colors};
use compose::prelude::Color;
use compose::runtime::{MutableState, mutable_state_of};
use compose::ui::window::Overlay;
use compose::material::widgets::{
    BareTextField, DialogEx, DialogTitleAlignment, DialogWithTitle as Dialog, GlassOrBg,
    SelectableText, Text, set_on_submit,
};

use super::{ctl, icons, theme};
use crate::fs::format::{format_mtime_locale, human_size};
use crate::fs::ops::ConflictPolicy;
use crate::i18n::t;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, ClipKind, MainLazy};

const CARD_W: f32 = 460.0;
const BTN_H: f32 = 32.0;
const LABEL_W: f32 = 92.0;

/// 当前打开的浮层（属性优先，其次冲突，最后永久删除确认）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    None,
    Props,
    OpenWith,
    Conflict,
    Purge(usize),
}

static OPEN_WITH_SEARCH: MainLazy<RefCell<Option<MutableState<String>>>> =
    MainLazy::new(|| RefCell::new(None));

// Toast 不是对话框，继续用固定 key；对话框交给 compose 的 Dialog 管理浮层。
const K_TOAST: u64 = 0x464D_0002;

fn open_with_search_st() -> MutableState<String> {
    OPEN_WITH_SEARCH.with(|s| {
        let mut s = s.borrow_mut();
        *s.get_or_insert_with(|| mutable_state_of(String::new()))
    })
}

/// 冲突对话框的新名称输入框、展开态与「应用到所有文件」勾选。
/// 这些都是纯 UI 输入状态，和 `OPEN_WITH_SEARCH` 一样交给 compose 管理。
static CONFLICT_NEW_NAME: MainLazy<RefCell<Option<MutableState<String>>>> =
    MainLazy::new(|| RefCell::new(None));
static CONFLICT_NAME_OPEN: MainLazy<RefCell<Option<MutableState<bool>>>> =
    MainLazy::new(|| RefCell::new(None));
static CONFLICT_APPLY_ALL: MainLazy<RefCell<Option<MutableState<bool>>>> =
    MainLazy::new(|| RefCell::new(None));
static CONFLICT_INIT_KEY: MainLazy<RefCell<Option<String>>> = MainLazy::new(|| RefCell::new(None));

fn conflict_name_st() -> MutableState<String> {
    CONFLICT_NEW_NAME.with(|s| {
        let mut s = s.borrow_mut();
        *s.get_or_insert_with(|| mutable_state_of(String::new()))
    })
}

fn conflict_open_st() -> MutableState<bool> {
    CONFLICT_NAME_OPEN.with(|s| {
        let mut s = s.borrow_mut();
        *s.get_or_insert_with(|| mutable_state_of(true))
    })
}

fn conflict_apply_all_st() -> MutableState<bool> {
    CONFLICT_APPLY_ALL.with(|s| {
        let mut s = s.borrow_mut();
        *s.get_or_insert_with(|| mutable_state_of(false))
    })
}

/// 属性对话框的文件在打开期间可能被外部删掉；此时不要再挂遮罩，
/// 否则 `props_card()` 直接返回后会留下一个空白但吞点击的浮层。
fn props_available() -> bool {
    state::props_path().map(|p| p.exists()).unwrap_or(false)
}

fn layer() -> Layer {
    if props_available() {
        Layer::Props
    } else if state::open_with_snapshot().is_some() {
        Layer::OpenWith
    } else if !state::conflict_entries().is_empty() {
        Layer::Conflict
    } else {
        match state::purge_request() {
            Some(p) => Layer::Purge(p.len()),
            None => Layer::None,
        }
    }
}

/// 由 shell 每帧组合一次。
pub fn dialog_layer() {
    let which = layer();
    if !matches!(which, Layer::OpenWith) {
        let search = open_with_search_st();
        if !search.read_clone().is_empty() {
            search.set(String::new());
        }
    }
    match which {
        Layer::Props => props_card(),
        Layer::OpenWith => open_with_card(),
        Layer::Conflict => conflict_card(),
        Layer::Purge(n) => purge_card(n),
        Layer::None => {}
    }
    progress_dialog();
    toast_layer();
}

/// 模态对话框：桌面端由 `DialogWithTitle` 开原生窗口，标题栏拖动/关闭都由框架负责。
/// 关闭由调用方的 `on_dismiss` 回投；测试里没有窗口上下文，仍走浮层以便验证内容绘制。
fn modal(
    title: String,
    open: bool,
    h: f32,
    on_dismiss: impl Fn() + 'static,
    content: impl Fn() + 'static,
) {
    #[cfg(test)]
    {
        let _ = title;
        DialogEx(open, on_dismiss, true, card_modifier(h), content);
    }
    #[cfg(not(test))]
    Dialog(
        open,
        title,
        DialogTitleAlignment::Start,
        CARD_W,
        h,
        true,
        on_dismiss,
        content,
    );
}

fn card(title: String, h: f32, content: impl Fn() + 'static) {
    modal(title, true, h, || dispatch(Intent::Escape), content);
}

fn card_modifier(h: f32) -> Modifier {
    let colors = theme_colors();
    GlassOrBg(
        Modifier::new().align(Alignment::Center).size(CARD_W, h),
        glass_spec(),
        colors.surface,
        theme::R_CARD,
    )
    .shadow(6.0, theme::R_CARD, Color::rgba(0.0, 0.0, 0.0, 0.10))
    .border(1.0, colors.outline_variant, theme::R_CARD)
    .clip(theme::R_CARD)
}

/// 标题交给 `DialogWithTitle` 后，内容顶部只保留一行补充说明。
fn dialog_sub(sub: String) {
    if sub.is_empty() {
        return;
    }
    let colors = theme_colors();
    Text(
        &sub,
        theme::caption(colors.on_surface_variant),
        Modifier::new()
            .fill_max_width()
            .padding_ltrb(22.0, 8.0, 22.0, 4.0),
    );
}

/// 「标签 — 值」一行。
fn group_label(text: String) {
    let colors = theme_colors();
    Text(
        &text,
        theme::caption(colors.primary),
        Modifier::new()
            .fill_max_width()
            .padding_ltrb(22.0, 10.0, 22.0, 2.0),
    );
}

fn kv(label: String, value: String, selectable: bool) {
    let colors = theme_colors();
    Row(
        Modifier::new()
            .fill_max_width()
            .padding_ltrb(22.0, 2.0, 22.0, 2.0),
        Arrangement::Start,
        CrossAxisAlignment::Start,
        move || {
            Text(
                &label,
                theme::caption(colors.on_surface_variant),
                Modifier::new().width(LABEL_W),
            );
            if selectable {
                // 完整路径要能拖选 / 双击 / Ctrl+C 复制，用框架的只读可选中文本。
                SelectableText(
                    value.clone(),
                    theme::body(colors.on_surface),
                    Modifier::new()
                        .height(22.0)
                        .width(CARD_W - 44.0 - LABEL_W),
                );
            } else {
                ctl::clip_text(
                    &value,
                    theme::body(colors.on_surface),
                    CARD_W - 44.0 - LABEL_W,
                    0,
                    Modifier::new().height(22.0),
                );
            }
        },
    );
}

fn button(label: String, w: f32, primary: bool, on_click: impl FnMut() + 'static) {
    let colors = theme_colors();
    let dark = colors.is_dark();
    let bg = if primary {
        theme::accent(dark)
    } else {
        colors.surface_container_high
    };
    let fg = if primary {
        colors.on_primary
    } else {
        colors.on_surface
    };
    let border = if primary { bg } else { colors.outline_variant };
    ctl::pressable(
        Modifier::new()
            .size(w, BTN_H)
            .background(bg, 4.0)
            .border(1.0, border, 4.0),
        4.0,
        true,
        on_click,
        move || {
            ctl::clip_text(
                &label,
                theme::body(fg),
                w - 14.0,
                1,
                Modifier::new().height(BTN_H),
            );
        },
    );
}

// ══════════════════════════════ 属性 ══════════════════════════════

fn props_card() {
    let Some(p) = state::props_snapshot() else {
        return;
    };
    let colors = theme_colors();
    let title = p.title.clone();
    let glyph = icons::glyph_for_path(&p.path, p.is_dir);
    let type_text = if p.count_truncated {
        format!("{}（仅统计前 20000 项）", p.type_text)
    } else {
        p.type_text.clone()
    };
    let location = p
        .path
        .parent()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.volume.clone());
    let mut basic_rows: Vec<(String, String)> = vec![
        (t("位置"), location),
        (
            t("大小"),
            format!("{}（{} 字节）", p.size_text, p.size_bytes),
        ),
    ];
    if let Some(n) = p.item_count {
        basic_rows.push((
            t("包含"),
            format!("{} {}", n, t("个文件")),
        ));
    }
    basic_rows.push((t("属性"), p.attrs.clone()));
    let detail_rows: Vec<(String, String)> = vec![
        (t("创建时间"), p.created.clone()),
        (t("修改时间"), p.modified.clone()),
        (t("访问时间"), p.accessed.clone()),
        (t("所有者"), p.owner.clone()),
        (t("权限"), p.permissions.clone()),
        (t("完整路径"), p.full_path.clone()),
    ];
    let mut volume_rows: Vec<(String, String)> = Vec::new();
    if p.total_bytes > 0 {
        volume_rows.push((
            t("卷"),
            format!("{} · {} 可用，共 {}", p.volume, p.free_text, p.total_text),
        ));
    }
    let full_path = p.full_path.clone();
    card(title, 560.0, move || {
        let type_text = type_text.clone();
        let basic_rows = basic_rows.clone();
        let detail_rows = detail_rows.clone();
        let volume_rows = volume_rows.clone();
        let full_path = full_path.clone();
        Column(
            Modifier::new().fill_max_size(),
            Arrangement::Start,
            CrossAxisAlignment::Stretch,
            move || {
                let full_path = full_path.clone();
                let type_text = type_text.clone();
                dialog_sub(t("属性"));
                Row(
                    Modifier::new()
                        .fill_max_width()
                        .padding_ltrb(22.0, 4.0, 22.0, 10.0),
                    Arrangement::Start,
                    CrossAxisAlignment::Center,
                    move || {
                        let type_text = type_text.clone();
                        icons::entry_icon(glyph, 48.0, Modifier::new());
                        Text(
                            type_text,
                            theme::body(colors.on_surface_variant),
                            Modifier::new().padding_ltrb(12.0, 0.0, 0.0, 0.0),
                        );
                    },
                );
                group_label(t("基本信息"));
                for (label, value) in basic_rows.clone() {
                    kv(label, value, false);
                }
                group_label(t("详细信息"));
                for (label, value) in detail_rows.clone() {
                    let selectable = label == t("完整路径");
                    kv(label, value, selectable);
                }
                if !volume_rows.is_empty() {
                    group_label(t("卷信息"));
                    for (label, value) in volume_rows.clone() {
                        kv(label, value, false);
                    }
                }
                Spacer(Modifier::new().weight(1.0, false));
                Row(
                    Modifier::new()
                        .fill_max_width()
                        .padding_ltrb(22.0, 10.0, 22.0, 16.0),
                    Arrangement::End,
                    CrossAxisAlignment::Center,
                    move || {
                        button(t("复制路径"), 92.0, false, {
                            let p = full_path.clone();
                            move || dispatch(Intent::CopyPath(Some(PathBuf::from(p.clone()))))
                        });
                        Spacer(Modifier::new().width(8.0));
                        button(t("确定"), 88.0, true, || {
                            dispatch(Intent::CloseProperties)
                        });
                    },
                );
            },
        );
    });
}

// ══════════════════════════════ 打开方式 ══════════════════════════════

fn open_with_card() {
    let Some(req) = state::open_with_snapshot() else {
        return;
    };
    let colors = theme_colors();
    let title = t("打开方式");
    let sub = if req.paths.len() > 1 {
        format!("{} {} {}", t("选择用于"), req.paths.len(), t("个文件"))
    } else {
        req.paths
            .first()
            .map(|p| file_label(p))
            .unwrap_or_default()
    };
    let search = open_with_search_st();
    let query = search.read_clone().trim().to_lowercase();
    let apps: Vec<(usize, crate::fs::open_with::OpenWithApp)> = req
        .apps
        .iter()
        .cloned()
        .enumerate()
        .filter(|(_, app)| query.is_empty() || app.label.to_lowercase().contains(&query))
        .collect();
    let first_match = apps.first().map(|(i, _)| *i);
    let default_id = req.default_id.clone();
    let selected = req.selected;
    let set_default = req.set_default;
    let ext = req.ext.clone();

    card(title, 460.0, move || {
        let apps = apps.clone();
        let default_id = default_id.clone();
        let ext = ext.clone();
        let sub = sub.clone();
        let search = search.clone();
        let first_match = first_match;
        Column(
            Modifier::new().fill_max_size(),
            Arrangement::Start,
            CrossAxisAlignment::Stretch,
            move || {
                let apps = apps.clone();
                let default_id = default_id.clone();
                let ext = ext.clone();
                let sub = sub.clone();
                let search = search.clone();
                dialog_sub(sub);
                let search_box = add_node(
                    Policy::Box(Alignment::CenterStart),
                    Modifier::new()
                        .fill_max_width()
                        .padding_ltrb(22.0, 4.0, 22.0, 0.0),
                );
                {
                    let box_id = search_box.clone();
                    with_content_scope(box_id.clone(), move || {
                        let field_box = add_node(
                            Policy::Box(Alignment::CenterStart),
                            Modifier::new()
                                .fill_max_width()
                                .height(30.0)
                                .background(colors.surface_container_high, 4.0)
                                .padding_ltrb(8.0, 0.0, 8.0, 0.0),
                        );
                        {
                            let field_id = field_box.clone();
                            with_content_scope(field_id.clone(), move || {
                                Row(
                                    Modifier::new(),
                                    Arrangement::Start,
                                    CrossAxisAlignment::Center,
                                    move || {
                                        BareTextField(
                                            search.clone(),
                                            &t("搜索应用"),
                                            Modifier::new().weight(1.0, false),
                                        );
                                    },
                                );
                                let submit = search.clone();
                                let query = search.clone();
                                set_on_submit(submit, move || {
                                    if query.read_clone().trim().is_empty() {
                                        dispatch(Intent::ConfirmOpenWith);
                                    } else if let Some(i) = first_match {
                                        dispatch(Intent::SelectOpenWithApp(i));
                                    }
                                });
                                let field = {
                                    let node = field_id.borrow();
                                    node.children
                                        .first()
                                        .and_then(|row| row.borrow().children.first().cloned())
                                };
                                if let Some(field) = field {
                                    let target = field.clone();
                                    field_id.borrow_mut().on_click = Some(Box::new(move || {
                                        let (fx, fy, fw, fh) = node_abs_rect(target.clone());
                                        let (px, py) = last_pointer_global();
                                        let lx = (px - fx).clamp(0.0, fw.max(1.0));
                                        let ly = (py - fy).clamp(0.0, fh.max(1.0));
                                        dispatch_click_at(target.clone(), lx, ly);
                                    }));
                                }
                            });
                        }
                    });
                }
                Column(
                    Modifier::new()
                        .fill_max_width()
                        .weight(1.0, true)
                        .padding_ltrb(22.0, 4.0, 22.0, 0.0)
                        .VerticalScroll(),
                    Arrangement::Start,
                    CrossAxisAlignment::Stretch,
                    move || {
                        if apps.is_empty() {
                            Text(
                                &t("未找到应用"),
                                theme::caption(colors.on_surface_variant),
                                Modifier::new().padding_ltrb(4.0, 6.0, 0.0, 0.0),
                            );
                        }
                        for (i, app) in apps.clone() {
                            let is_default = default_id
                                .as_ref()
                                .map(|id| id == &app.id)
                                .unwrap_or(false);
                            open_with_app_row(app, i == selected, is_default, i);
                        }
                    },
                );
                Spacer(Modifier::new().height(6.0));
                Row(
                    Modifier::new()
                        .fill_max_width()
                        .padding_ltrb(22.0, 6.0, 22.0, 16.0),
                    Arrangement::Start,
                    CrossAxisAlignment::Center,
                    move || {
                        let supported = ext.is_some();
                        let label = if supported {
                            t("设为默认")
                        } else {
                            t("设为默认（同类文件）")
                        };
                        // 整个「复选框 + 文案」都是同一个点击区。只让 18px 方块可点的话，
                        // 点文字会落到遮罩上触发 Escape，看起来就是对话框自己关闭了。
                        ctl::pressable(
                            Modifier::new().height(24.0),
                            4.0,
                            supported,
                            move || dispatch(Intent::SetOpenWithDefault(!set_default)),
                            move || {
                                let colors = theme_colors();
                                let label = label.clone();
                                let text_color = if supported {
                                    colors.on_surface
                                } else {
                                    colors.on_surface_variant.with_alpha(0.55)
                                };
                                let mark = if set_default {
                                    colors.primary
                                } else {
                                    colors.outline
                                };
                                let bg = if set_default {
                                    colors.primary
                                } else {
                                    Color::TRANSPARENT
                                };
                                let fg = if supported {
                                    colors.on_primary
                                } else {
                                    colors.on_primary.with_alpha(0.5)
                                };
                                Row(
                                    Modifier::new(),
                                    Arrangement::Start,
                                    CrossAxisAlignment::Center,
                                    move || {
                                        Box(
                                            Modifier::new()
                                                .size(18.0, 18.0)
                                                .background(bg, 3.0)
                                                .border(1.0, mark, 3.0),
                                            Alignment::Center,
                                            move || {
                                                if set_default {
                                                    icon(IconName::Check, 12.0, fg, Modifier::new());
                                                }
                                            },
                                        );
                                        Spacer(Modifier::new().width(8.0));
                                        Text(&label, theme::body(text_color), Modifier::new());
                                    },
                                );
                            },
                        );
                        Spacer(Modifier::new().weight(1.0, false));
                        button(t("取消"), 84.0, false, || dispatch(Intent::CancelOpenWith));
                        Spacer(Modifier::new().width(8.0));
                        button(t("打开"), 84.0, true, || dispatch(Intent::ConfirmOpenWith));
                    },
                );
            },
        );
    });
}

fn open_with_app_row(app: crate::fs::open_with::OpenWithApp, selected: bool, is_default: bool, i: usize) {
    let colors = theme_colors();
    let bg = if selected {
        colors.primary_container
    } else {
        Color::TRANSPARENT
    };
    ctl::pressable(
        Modifier::new().fill_max_width().height(32.0).background(bg, 4.0),
        4.0,
        true,
        move || dispatch(Intent::SelectOpenWithApp(i)),
        move || {
            if selected {
                icon(IconName::Check, 13.0, colors.primary, Modifier::new());
            } else {
                Spacer(Modifier::new().width(13.0));
            }
            ctl::clip_text(
                &app.label,
                theme::body(colors.on_surface),
                270.0,
                0,
                Modifier::new().height(24.0).padding_ltrb(8.0, 0.0, 0.0, 0.0),
            );
            if is_default {
                Text(
                    &t("当前默认"),
                    theme::caption(colors.on_surface_variant),
                    Modifier::new().padding_ltrb(8.0, 0.0, 0.0, 0.0),
                );
            }
        },
    );
}

// ══════════════════════════════ 冲突 ══════════════════════════════

/// 冲突对话框里的一侧文件卡片：文档图标 + 名称 + 大小 + 上次修改时间。
fn conflict_file_card(
    label: String,
    path: PathBuf,
    size: String,
    time: String,
    is_dir: bool,
) {
    let colors = theme_colors();
    let glyph = icons::glyph_for_path(&path, is_dir);
    let name = file_label(&path);
    let full = path.to_string_lossy().into_owned();
    Box(
        Modifier::new()
            .fill_max_width()
            .height(92.0)
            .background(colors.surface_container, 6.0)
            .padding_ltrb(10.0, 8.0, 10.0, 8.0),
        Alignment::TopStart,
        move || {
            let label = label.clone();
            let name = name.clone();
            let full = full.clone();
            let size = size.clone();
            let time = time.clone();
            Row(
                Modifier::new().fill_max_size(),
                Arrangement::Start,
                CrossAxisAlignment::Center,
                move || {
                    let label = label.clone();
                    let name = name.clone();
                    let full = full.clone();
                    let size = size.clone();
                    let time = time.clone();
                    Box(
                        Modifier::new()
                            .size(48.0, 54.0)
                            .background(colors.surface, 4.0)
                            .border(1.0, colors.outline_variant, 4.0),
                        Alignment::Center,
                        move || {
                            icons::entry_icon(glyph, 30.0, Modifier::new());
                        },
                    );
                    Spacer(Modifier::new().width(12.0));
                    Column(
                        Modifier::new().weight(1.0, false),
                        Arrangement::Start,
                        CrossAxisAlignment::Start,
                        move || {
                            Text(&label, theme::subtitle(colors.on_surface), Modifier::new());
                            ctl::clip_text(
                                &name,
                                theme::body(colors.on_surface),
                                280.0,
                                0,
                                Modifier::new().padding_ltrb(0.0, 2.0, 0.0, 0.0),
                            );
                            Text(
                                &format!("{} {}", t("大小"), size),
                                theme::caption(colors.on_surface_variant),
                                Modifier::new().padding_ltrb(0.0, 2.0, 0.0, 0.0),
                            );
                            Text(
                                &format!("{}{}", t("上次修改："), time),
                                theme::caption(colors.on_surface_variant),
                                Modifier::new().padding_ltrb(0.0, 2.0, 0.0, 0.0),
                            );
                            ctl::clip_text(
                                &full,
                                theme::caption(colors.on_surface_variant),
                                280.0,
                                0,
                                Modifier::new().padding_ltrb(0.0, 1.0, 0.0, 0.0),
                            );
                        },
                    );
                },
            );
        },
    );
}

fn conflict_card() {
    let colors = theme_colors();
    let items = state::conflict_entries();
    let Some((src, dst)) = items.first().cloned() else {
        return;
    };
    let dir = dst
        .parent()
        .map(file_label)
        .unwrap_or_else(|| t("目标文件夹"));
    let target_name = file_label(&dst);
    let title = format!("{} \"{}\" {}", t("替换"), target_name, t("文件？"));
    let batch = if items.len() > 1 {
        format!(" · {}/{}", 1, items.len())
    } else {
        String::new()
    };
    let desc = format!(
        "\"{}\"{}。{}{}",
        dir,
        t("中已经存在一个同名的文件"),
        t("若替换它，将覆盖其内容。"),
        batch
    );
    let (src_size, src_time) = conflict_parts(&src);
    let (dst_size, dst_time) = conflict_parts(&dst);
    let src_is_dir = src.is_dir();
    let dst_is_dir = dst.is_dir();

    // 每次换了一组冲突目标，就把输入框重置成目标文件名；用户清空后不再反复重置。
    let init_key = dst.to_string_lossy().into_owned();
    if CONFLICT_INIT_KEY.with(|k| k.borrow().as_deref() != Some(init_key.as_str())) {
        conflict_name_st().set(target_name.clone());
        conflict_open_st().set(true);
        CONFLICT_INIT_KEY.with(|k| *k.borrow_mut() = Some(init_key));
    }
    let name_st = conflict_name_st();
    let open_st = conflict_open_st();
    let apply_st = conflict_apply_all_st();
    // 输入的名字只要在当前目标目录里还不存在，就是一次重命名，而不是替换原文件。
    let typed = name_st.read_clone();
    let typed_file = Path::new(&typed)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let typed_target = dst.parent().map(|dir| dir.join(&typed_file));
    let is_rename = !typed.trim().is_empty()
        && typed != target_name
        && typed_target.as_ref().is_none_or(|p| !p.exists());
    let action_label = if is_rename { t("重命名") } else { t("替换") };

    card(t("文件冲突"), 560.0, move || {
        let title = title.clone();
        let desc = desc.clone();
        let src = src.clone();
        let dst = dst.clone();
        let target_name = target_name.clone();
        let src_size = src_size.clone();
        let src_time = src_time.clone();
        let dst_size = dst_size.clone();
        let dst_time = dst_time.clone();
        let name_st = name_st.clone();
        let open_st = open_st.clone();
        let apply_st = apply_st.clone();
        let action_label = action_label.clone();
        Column(
            Modifier::new().fill_max_size(),
            Arrangement::Start,
            CrossAxisAlignment::Stretch,
            move || {
                let title = title.clone();
                let desc = desc.clone();
                let src = src.clone();
                let dst = dst.clone();
                let target_name = target_name.clone();
                let src_size = src_size.clone();
                let src_time = src_time.clone();
                let dst_size = dst_size.clone();
                let dst_time = dst_time.clone();
                let name_st = name_st.clone();
                let open_st = open_st.clone();
                let apply_st = apply_st.clone();
                let action_label = action_label.clone();
                Column(
                    Modifier::new()
                        .fill_max_width()
                        .weight(1.0, true)
                        .padding_ltrb(18.0, 14.0, 18.0, 14.0),
                    Arrangement::Start,
                    CrossAxisAlignment::Stretch,
                    move || {
                        let title = title.clone();
                        let desc = desc.clone();
                        let src = src.clone();
                        let target_name = target_name.clone();
                        let src_size = src_size.clone();
                        let src_time = src_time.clone();
                        let dst_size = dst_size.clone();
                        let dst_time = dst_time.clone();
                        let name_st = name_st.clone();
                        let open_st = open_st.clone();
                        let apply_st = apply_st.clone();
                        let action_label = action_label.clone();
                        Row(
                            Modifier::new().fill_max_width(),
                            Arrangement::Start,
                            CrossAxisAlignment::Start,
                            move || {
                                let title = title.clone();
                                let desc = desc.clone();
                                icon(
                                    IconName::Warning,
                                    42.0,
                                    colors.on_surface,
                                    Modifier::new().padding_ltrb(0.0, 2.0, 0.0, 0.0),
                                );
                                Spacer(Modifier::new().width(12.0));
                                Column(
                                    Modifier::new().weight(1.0, false),
                                    Arrangement::Start,
                                    CrossAxisAlignment::Start,
                                    move || {
                                        Text(
                                            &title,
                                            theme::subtitle(colors.on_surface),
                                            Modifier::new(),
                                        );
                                        Text(
                                            &desc,
                                            theme::body(colors.on_surface_variant),
                                            Modifier::new().padding_ltrb(0.0, 6.0, 0.0, 0.0),
                                        );
                                    },
                                );
                            },
                        );
                        Spacer(Modifier::new().height(14.0));
                        // Linux Mint 的语义：上-card 是目标处现存的文件（会被覆盖的那个），
                        // 下-card 是要复制过来的源文件。
                        conflict_file_card(
                            t("原文件"),
                            dst.clone(),
                            dst_size,
                            dst_time,
                            dst_is_dir,
                        );
                        Spacer(Modifier::new().height(8.0));
                        conflict_file_card(
                            t("替换为"),
                            src.clone(),
                            src_size.clone(),
                            src_time.clone(),
                            src_is_dir,
                        );

                        Spacer(Modifier::new().height(12.0));
                        let open = open_st.get();
                        ctl::pressable(
                            Modifier::new().fill_max_width().height(24.0),
                            4.0,
                            true,
                            {
                                let st = open_st.clone();
                                move || st.set(!open)
                            },
                            move || {
                                Row(
                                    Modifier::new().fill_max_width(),
                                    Arrangement::Start,
                                    CrossAxisAlignment::Center,
                                    move || {
                                        icon(
                                            if open {
                                                IconName::ChevronDown
                                            } else {
                                                IconName::ChevronRight
                                            },
                                            12.0,
                                            colors.on_surface_variant,
                                            Modifier::new(),
                                        );
                                        Text(
                                            &t("为目标选择一个新名称(S)"),
                                            theme::body(colors.on_surface),
                                            Modifier::new().padding_ltrb(4.0, 0.0, 0.0, 0.0),
                                        );
                                    },
                                );
                            },
                        );
                        if open {
                            Spacer(Modifier::new().height(6.0));
                            let reset_name = target_name.clone();
                            let reset_st = name_st.clone();
                            Row(
                                Modifier::new().fill_max_width(),
                                Arrangement::Start,
                                CrossAxisAlignment::Center,
                                move || {
                                    let field_box = add_node(
                                        Policy::Box(Alignment::CenterStart),
                                        Modifier::new()
                                            .weight(1.0, false)
                                            .height(30.0)
                                            .background(colors.surface_container_high, 4.0)
                                            .padding_ltrb(8.0, 0.0, 8.0, 0.0),
                                    );
                                    {
                                        let field_id = field_box.clone();
                                        with_content_scope(field_id.clone(), move || {
                                            BareTextField(
                                                reset_st,
                                                "",
                                                Modifier::new().fill_max_width(),
                                            );
                                            // 输入框埋在卡片里，真实点击可能落在 box 上；把点击
                                            // 按坐标转交给输入框，否则卡片的空点击区会吞掉它。
                                            let field = field_id
                                                .borrow()
                                                .children
                                                .first()
                                                .and_then(|row| {
                                                    row.borrow().children.first().cloned()
                                                });
                                            if let Some(field) = field {
                                                field_id.borrow_mut().on_click = Some(Box::new(
                                                    move || {
                                                        let (fx, fy, fw, fh) =
                                                            node_abs_rect(field.clone());
                                                        let (px, py) = last_pointer_global();
                                                        let lx = (px - fx).clamp(0.0, fw.max(1.0));
                                                        let ly = (py - fy).clamp(0.0, fh.max(1.0));
                                                        dispatch_click_at(field.clone(), lx, ly);
                                                    },
                                                ));
                                            }
                                        });
                                    }
                                    Spacer(Modifier::new().width(8.0));
                                    button(t("重置"), 64.0, false, {
                                        let st = name_st.clone();
                                        let name = reset_name.clone();
                                        move || st.set(name.clone())
                                    });
                                },
                            );
                        }

                        Spacer(Modifier::new().height(8.0));
                        let checked = apply_st.get();
                        ctl::pressable(
                            Modifier::new().fill_max_width().height(22.0),
                            4.0,
                            true,
                            {
                                let st = apply_st.clone();
                                move || st.set(!checked)
                            },
                            move || {
                                Row(
                                    Modifier::new().fill_max_width(),
                                    Arrangement::Start,
                                    CrossAxisAlignment::Center,
                                    move || {
                                        if checked {
                                            icon(
                                                IconName::Check,
                                                14.0,
                                                colors.primary,
                                                Modifier::new(),
                                            );
                                        } else {
                                            Canvas(
                                                Modifier::new().size(14.0, 14.0),
                                                move |b, x, y, w, h| {
                                                    b.stroke_rrect(
                                                        x + 1.0,
                                                        y + 1.0,
                                                        w - 2.0,
                                                        h - 2.0,
                                                        2.0,
                                                        colors.outline_variant,
                                                        1.5,
                                                    );
                                                },
                                            );
                                        }
                                        Text(
                                            &t("将此操作应用到所有文件"),
                                            theme::body(colors.on_surface_variant),
                                            Modifier::new().padding_ltrb(6.0, 0.0, 0.0, 0.0),
                                        );
                                    },
                                );
                            },
                        );
                        // 当前传输本来就按整批策略执行，勾选状态由 UI 保存，选择对全部冲突项生效。
                        Spacer(Modifier::new().weight(1.0, false));
                        Row(
                            Modifier::new().fill_max_width(),
                            Arrangement::End,
                            CrossAxisAlignment::Center,
                            move || {
                                let action_label = action_label.clone();
                                button(t("取消(C)"), 78.0, false, || {
                                    dispatch(Intent::CancelConflict)
                                });
                                Spacer(Modifier::new().width(8.0));
                                button(t("跳过(S)"), 78.0, false, || {
                                    dispatch(Intent::ResolveConflict(ConflictPolicy::Skip))
                                });
                                Spacer(Modifier::new().width(8.0));
                                button(t("就地复制(U)"), 104.0, false, || {
                                    dispatch(Intent::ResolveConflict(ConflictPolicy::KeepBoth))
                                });
                                Spacer(Modifier::new().width(8.0));
                                let st = name_st.clone();
                                let original = target_name.clone();
                                button(action_label, 70.0, true, move || {
                                    let typed = st.read_clone();
                                    let policy = if typed.trim().is_empty() || typed == original {
                                        ConflictPolicy::Overwrite
                                    } else {
                                        ConflictPolicy::CustomName(typed)
                                    };
                                    dispatch(Intent::ResolveConflict(policy));
                                });
                            },
                        );
                    },
                );
            },
        );
    });
}

fn file_label(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

/// 冲突项的「大小、时间」两行摘要。
///
/// 优先用文件系统报告的创建时间；某些平台（如 Linux 的旧内核）不支持 birthtime，
/// 这时退回修改时间，至少让用户能看出两个同名文件是不是同一份。
fn conflict_parts(p: &Path) -> (String, String) {
    let Ok(meta) = std::fs::metadata(p) else {
        return ("—".to_string(), String::new());
    };
    let size = human_size(meta.len(), meta.is_dir());
    let time = meta
        .created()
        .or_else(|_| meta.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| format_mtime_locale(d.as_millis() as i64))
        .unwrap_or_default();
    (size, time)
}

#[cfg(test)]
fn conflict_detail(p: &Path) -> String {
    let (size, time) = conflict_parts(p);
    if time.is_empty() {
        size
    } else {
        format!("{size} · {time}")
    }
}

// ══════════════════════════════ 永久删除确认 ══════════════════════════════

fn purge_card(n: usize) {
    let colors = theme_colors();
    card(
        format!("{} {n} {}", t("是否要永久删除这"), t("个项目？")),
        172.0,
        move || {
            Column(
                Modifier::new().fill_max_size(),
                Arrangement::Start,
                CrossAxisAlignment::Stretch,
                move || {
                    dialog_sub(t("项目不进入回收站，删除后无法恢复。"));
                    Row(
                        Modifier::new()
                            .fill_max_width()
                            .padding_ltrb(22.0, 8.0, 22.0, 0.0),
                        Arrangement::Start,
                        CrossAxisAlignment::Center,
                        move || {
                            icon(
                                IconName::Delete,
                                22.0,
                                colors.on_surface_variant,
                                Modifier::new(),
                            );
                            Text(
                                &format!("{n} {}", t("个项目")),
                                theme::body(colors.on_surface),
                                Modifier::new().padding_ltrb(10.0, 0.0, 0.0, 0.0),
                            );
                        },
                    );
                    Spacer(Modifier::new().weight(1.0, false));
                    Row(
                        Modifier::new()
                            .fill_max_width()
                            .padding_ltrb(22.0, 10.0, 22.0, 16.0),
                        Arrangement::End,
                        CrossAxisAlignment::Center,
                        move || {
                            button(t("删除"), 88.0, true, || {
                                dispatch(Intent::AnswerPurge(true))
                            });
                            Spacer(Modifier::new().width(8.0));
                            button(t("取消"), 88.0, false, || {
                                dispatch(Intent::AnswerPurge(false))
                            });
                        },
                    );
                },
            );
        },
    );
}

// ══════════════════════════════ 进度 ══════════════════════════════

/// 大文件/文件夹传输的进度对话框。和其余对话框一样是模态窗口，
/// 关闭按钮等同「中止」；后台每 4 MiB 回投一次字节数，这里只按快照重绘。
pub fn progress_dialog() {
    let p = state::progress_state();
    let open = p.is_some();
    let title = p.as_ref().map(|p| match p.kind {
        ClipKind::Copy => t("正在复制"),
        ClipKind::Cut => t("正在移动"),
    }).unwrap_or_default();
    let transfer_id = p.as_ref().map(|p| p.id);
    let content_title = title.clone();
    let content = move || {
        let Some(p) = p.clone() else { return };
        let title = content_title.clone();
        let colors = theme_colors();
        let frac = if p.total > 0 {
            (p.done as f32 / p.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let pct = if p.total > 0 {
            format!("{}%", (frac * 100.0).round() as i32)
        } else {
            t("正在计算…")
        };
        let amount = if p.total > 0 {
            t("%s / %s")
                .replacen("%s", &crate::fs::format::human_size(p.done, false), 1)
                .replacen("%s", &crate::fs::format::human_size(p.total, false), 1)
        } else {
            crate::fs::format::human_size(p.done, false)
        };
        // started_ms=0 只出现在测试夹具里；真实传输一定有开始时刻。
        let elapsed = if p.started_ms > 0 {
            crate::fs::format::now_ms().saturating_sub(p.started_ms) as f64 / 1000.0
        } else {
            0.0
        };
        let valid_rate = p.done > 0 && elapsed >= 0.05;
        let speed = if valid_rate {
            format!("{}/s", crate::fs::format::human_size((p.done as f64 / elapsed) as u64, false))
        } else {
            String::new()
        };
        let eta = if valid_rate && p.total > p.done {
            let remain = ((p.total - p.done) as f64 / (p.done as f64 / elapsed)).ceil() as u64;
            format!("{} {}", t("剩余"), crate::fs::format::duration_text(remain))
        } else {
            String::new()
        };
        let current = p.current.clone();
        let id = p.id;
        let paused = p.paused;
        let status = if paused {
            t("已暂停")
        } else {
            format!("{} · {}", speed, eta)
        };
        let acc = theme::accent(colors.is_dark());
        let track = colors.outline_variant;
                Column(
                        Modifier::new().fill_max_size(),
                        Arrangement::Start,
                        CrossAxisAlignment::Start,
                        move || {
                            let title = title.clone();
                            let pct = pct.clone();
                            let current = current.clone();
                            let amount = amount.clone();
                            let status = status.clone();
                            Row(
                                Modifier::new()
                                    .fill_max_width()
                                    .padding_ltrb(22.0, 16.0, 22.0, 0.0),
                                Arrangement::Start,
                                CrossAxisAlignment::Center,
                                move || {
                                    let title = title.clone();
                                    let pct = pct.clone();
                                    Text(
                                        &title,
                                        theme::subtitle(colors.on_surface),
                                        Modifier::new().weight(1.0, true),
                                    );
                                    Text(
                                        &pct,
                                        theme::body(colors.on_surface_variant),
                                        Modifier::new(),
                                    );
                                },
                            );
                            ctl::clip_text(
                                &current,
                                theme::caption(colors.on_surface_variant),
                                CARD_W - 44.0,
                                1,
                                Modifier::new()
                                    .padding_ltrb(22.0, 8.0, 22.0, 0.0)
                                    .height(20.0),
                            );
                            let bar = add_node(
                                Policy::Leaf,
                                Modifier::new()
                                    .fill_max_width()
                                    .height(10.0)
                                    .padding_ltrb(22.0, 12.0, 22.0, 0.0),
                            );
                            let f = frac;
                            bar.borrow_mut().draw =
                                Some(Box::new(move |b: &mut DrawBuilder, x, y, w, _h| {
                                    b.fill_rrect(x, y, w, 10.0, 5.0, track);
                                    if f > 0.0 {
                                        b.fill_rrect(x, y, (w * f).max(10.0), 10.0, 5.0, acc);
                                    }
                                }));
                            Text(
                                &amount,
                                theme::caption(colors.on_surface_variant),
                                Modifier::new().padding_ltrb(22.0, 12.0, 22.0, 0.0),
                            );
                            Text(
                                &status,
                                theme::caption(colors.on_surface_variant),
                                Modifier::new()
                                    .padding_ltrb(22.0, 6.0, 22.0, 0.0)
                                    .height(18.0),
                            );
                            Row(
                                Modifier::new()
                                    .fill_max_width()
                                    .padding_ltrb(22.0, 10.0, 22.0, 14.0),
                                Arrangement::End,
                                CrossAxisAlignment::Center,
                                move || {
                                    if paused {
                                        ctl::icon_button(IconName::Play, 28.0, true, move || {
                                            dispatch(Intent::ResumeTransfer { id });
                                        });
                                    } else {
                                        ctl::icon_button(IconName::Pause, 28.0, true, move || {
                                            dispatch(Intent::PauseTransfer { id });
                                        });
                                    }
                                    Spacer(Modifier::new().width(8.0));
                                    ctl::icon_button(IconName::Stop, 28.0, true, move || {
                                        dispatch(Intent::CancelTransfer { id });
                                    });
                                },
                            );
                        },
                    );
    };
    modal(
        title,
        open,
        250.0,
        move || {
            if let Some(id) = transfer_id {
                dispatch(Intent::CancelTransfer { id });
            }
        },
        content,
    );
}

/// 列表区底部的复制/移动进度条（贴在内容区，不挡视线）。
pub fn progress_bar(p: &(u64, u64, String)) {
    let colors = theme_colors();
    let (done, total, current) = (p.0, p.1, p.2.clone());
    let frac = if total > 0 {
        (done as f32 / total as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let pct = format!("{}%", (frac * 100.0).round() as i32);
    Row(
        Modifier::new()
            .fill_max_width()
            .height(32.0)
            .background(colors.surface_container, 0.0)
            .padding_ltrb(12.0, 6.0, 12.0, 6.0),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            icons::entry_icon(crate::fs::entry::Glyph::Document, 16.0, Modifier::new());
            ctl::clip_text(
                &current,
                theme::caption(colors.on_surface),
                180.0,
                0,
                Modifier::new()
                    .height(20.0)
                    .padding_ltrb(8.0, 0.0, 0.0, 0.0),
            );
            let bar = add_node(Policy::Leaf, Modifier::new().weight(1.0, true).height(6.0));
            let acc = theme::accent(colors.is_dark());
            let track = colors.outline_variant;
            bar.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, _h| {
                b.fill_rrect(x, y, w, 6.0, 3.0, track);
                if frac > 0.0 {
                    b.fill_rrect(x, y, (w * frac).max(6.0), 6.0, 3.0, acc);
                }
            }));
            ctl::clip_text(
                &pct,
                theme::caption(colors.on_surface_variant),
                44.0,
                2,
                Modifier::new()
                    .height(20.0)
                    .padding_ltrb(8.0, 0.0, 0.0, 0.0),
            );
        },
    );
}

// ══════════════════════════════ Toast ══════════════════════════════

fn toast_layer() {
    let text = state::toast_text();
    let open = text.is_some();
    Overlay(K_TOAST, open, move || {
        let Some(msg) = text.clone() else { return };
        let colors = theme_colors();
        let w =
            (theme::text_width(&msg, &theme::body(colors.on_surface)) + 34.0).clamp(140.0, 540.0);
        Clickable(
            Modifier::new().fill_max_size().no_indication(),
            // 点横幅即关闭：只改本地 st 会被下一次重组按 `text.is_some()` 重置回去。
            move || {
                dispatch(Intent::DismissToast);
            },
            move || {
                let msg = msg.clone();
                Box(
                    Modifier::new().fill_max_size(),
                    Alignment::BottomCenter,
                    move || {
                        let id = add_node(
                            Policy::Leaf,
                            GlassOrBg(
                                Modifier::new()
                                    .size(w, 38.0)
                                    .offset(0.0, -44.0),
                                glass_spec(),
                                colors.surface_container_high,
                                6.0,
                            )
                            .border(1.0, colors.outline_variant, 6.0)
                            .shadow(8.0, 6.0, Color::rgba(0.0, 0.0, 0.0, 0.24)),
                        );
                        {
                            let txt = msg.clone();
                            id.borrow_mut().draw =
                                Some(Box::new(move |b: &mut DrawBuilder, x, y, cw, ch| {
                                    let st = theme::body(colors.on_surface);
                                    let tw = theme::text_width(&txt, &st);
                                    b.draw_text(
                                        x + (cw - tw).max(0.0) * 0.5,
                                        y + (ch - theme::line_height(&st)).max(0.0) * 0.5,
                                        &txt,
                                        &st,
                                        cw,
                                    );
                                }));
                        }
                    },
                );
            },
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use compose::foundation::Constraints;
    use compose::layout::{DrawCmd, create_root_node, draw_tree, perform_layout};
    use compose::OverlayHost;
    use compose::material::{ColorScheme, MaterialTheme};
    use compose::runtime::{Composition, Recomposer, advance_frame};
    use std::path::PathBuf;

    use crate::fs::open_with::{Launch, OpenWithApp};

    #[test]
    fn progress_dialog_draws_cancel_button() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        state::with_model(|m| {
            m.progress = Some(state::Progress {
                id: 5,
                kind: ClipKind::Copy,
                done: 4,
                total: 10,
                current: "big.iso".into(),
                paused: false,
                started_ms: 0,
            });
            m.quick_look = None;
        });
        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(|| {
            MaterialTheme(ColorScheme::light(), move || {
                OverlayHost(Modifier::new().fill_max_size(), move || {
                    progress_dialog();
                    // shell 里预览层排在进度层之后：它关闭时不能把进度浮层注销掉。
                    crate::ui::preview::quick_look_layer();
                });
            });
        });
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        let cmds = draw_tree(root);
        assert!(
            cmds.iter().any(|c| matches!(c, DrawCmd::Text { text, .. } if text == "正在复制")),
            "进度对话框应显示标题：{cmds:?}"
        );
        for label in ["暂停", "继续", "中止", "取消"] {
            assert!(
                !cmds
                    .iter()
                    .any(|c| matches!(c, DrawCmd::Text { text, .. } if text == label)),
                "控制按钮应改为图标，不应再出现文字 {label}：{cmds:?}"
            );
        }
        state::with_model(|m| m.progress = None);
    }

    #[test]
    fn progress_dialog_draws_resume_when_paused() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        state::with_model(|m| {
            m.progress = Some(state::Progress {
                id: 6,
                kind: ClipKind::Copy,
                done: 4,
                total: 10,
                current: "big.iso".into(),
                paused: true,
                started_ms: 0,
            });
            m.quick_look = None;
        });
        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(|| {
            MaterialTheme(ColorScheme::light(), move || {
                OverlayHost(Modifier::new().fill_max_size(), move || progress_dialog());
            });
        });
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        let cmds = draw_tree(root);
        assert!(
            cmds.iter()
                .any(|c| matches!(c, DrawCmd::Text { text, .. } if text == "已暂停")),
            "暂停态进度框应显示状态文案：{cmds:?}"
        );
        for label in ["暂停", "继续", "中止"] {
            assert!(
                !cmds
                    .iter()
                    .any(|c| matches!(c, DrawCmd::Text { text, .. } if text == label)),
                "控制按钮应改为图标，不应再出现文字 {label}：{cmds:?}"
            );
        }
        state::with_model(|m| m.progress = None);
    }

    #[test]
    fn open_with_card_draws_target_and_apps() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        let req = state::OpenWithReq {
            paths: vec![PathBuf::from("/tmp/report.txt")],
            apps: vec![
                OpenWithApp {
                    id: "system".into(),
                    label: "系统默认程序".into(),
                    launch: Launch::System,
                    mimes: Vec::new(),
                },
                OpenWithApp {
                    id: "desktop:gedit.desktop".into(),
                    label: "文本编辑器".into(),
                    launch: Launch::Exec("gedit %f".into()),
                    mimes: vec!["text/plain".into()],
                },
            ],
            selected: 0,
            set_default: false,
            ext: Some("txt".into()),
            default_id: None,
        };
        state::with_model(|m| m.open_with = Some(req));

        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(move || {
            MaterialTheme(ColorScheme::light(), move || {
                OverlayHost(Modifier::new().fill_max_size(), move || {
                    open_with_card();
                });
            });
        });
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        let cmds = draw_tree(root);

        // 标题由 DialogWithTitle 提供；内容里应保留目标文件说明。
        assert!(cmds
            .iter()
            .any(|c| matches!(c, DrawCmd::Text { text, .. } if text.contains("report.txt"))));
        assert!(cmds
            .iter()
            .any(|c| matches!(c, DrawCmd::Text { text, .. } if text == "文本编辑器")));

        state::with_model(|m| m.open_with = None);
    }

    #[test]
    fn conflict_card_draws_size_and_time_for_both_sides() {
        let _guard = state::UI_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "filemgr-conflict-card-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("same.iso");
        let dst = dir.join("other").join("same.iso");
        std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
        std::fs::write(&src, vec![0u8; 2048]).unwrap();
        std::fs::write(&dst, vec![0u8; 4096]).unwrap();

        state::with_model(|m| {
            m.conflict = Some(state::ConflictReq {
                items: vec![(src.clone(), dst.clone())],
                op: crate::mvi::PendingOp {
                    kind: ClipKind::Copy,
                    items: vec![src.clone()],
                    dest: dst.parent().unwrap().to_path_buf(),
                },
            });
        });
        // 输入的目标目录里不存在的名字，主按钮应实时切成「重命名」。
        CONFLICT_INIT_KEY.with(|k| {
            *k.borrow_mut() = Some(dst.to_string_lossy().into_owned());
        });
        conflict_name_st().set("renamed.iso".into());
        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(|| {
            MaterialTheme(ColorScheme::light(), move || {
                OverlayHost(Modifier::new().fill_max_size(), move || {
                    conflict_card();
                });
            });
        });
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        let cmds = draw_tree(root);
        let texts: Vec<&str> = cmds
            .iter()
            .filter_map(|c| match c {
                DrawCmd::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let at = |needle: &str| {
            texts
                .iter()
                .position(|s| s.contains(needle))
                .unwrap_or_else(|| panic!("应绘制 {needle}: {texts:?}"))
        };
        // 「原文件」是目标处的旧文件（4 KB），「替换为」是即将写入的源文件（2 KB）。
        let original = at("原文件");
        let old_size = at("4.00 KB");
        let replacement = at("替换为");
        let new_size = at("2.00 KB");
        assert!(
            original < old_size && old_size < replacement && replacement < new_size,
            "原文件/替换为对应反了: {texts:?}"
        );
        assert!(
            texts.iter().filter(|s| s.contains("上次修改：")).count() >= 2,
            "两侧都应显示创建/修改时间: {texts:?}"
        );
        assert!(
            texts.contains(&"重命名"),
            "输入未占用的新名字时主按钮应为重命名: {texts:?}"
        );
        let card_box = cmds
            .iter()
            .find_map(|c| match c {
                DrawCmd::FillRRect { x, y, w, h, .. }
                | DrawCmd::GlassPanel { x, y, w, h, .. }
                    if (*w - CARD_W).abs() < 1.0 && *h >= 540.0 =>
                {
                    Some((*x, *y, *h))
                }
                _ => None,
            })
            .expect("冲突卡片应使用足够高度");
        let cancel_y = cmds
            .iter()
            .find_map(|c| match c {
                DrawCmd::Text { y, text, .. } if text == "取消(C)" => Some(*y),
                _ => None,
            })
            .expect("应绘制底部取消按钮");
        assert!(
            cancel_y + 24.0 <= card_box.1 + card_box.2 - 8.0,
            "底部按钮应完整落在卡片内: card={card_box:?} cancel_y={cancel_y}"
        );

        state::with_model(|m| m.conflict = None);
        CONFLICT_INIT_KEY.with(|k| *k.borrow_mut() = None);
        conflict_name_st().set(String::new());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conflict_detail_shows_size_and_time() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-conflict-detail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.bin");
        std::fs::write(&file, vec![0u8; 2048]).unwrap();

        let detail = conflict_detail(&file);
        assert!(detail.starts_with("2.00 KB"), "大小应在最前: {detail}");
        assert!(detail.contains(" · "), "应带创建/修改时间: {detail}");
        assert_eq!(conflict_detail(&dir.join("missing.bin")), "—");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
