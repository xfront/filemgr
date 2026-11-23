//! 对话框层：属性、冲突、永久删除确认、进度与 Toast。
//!
//! 不用库里的 `Dialog`：它依赖锚点节点定位。这里统一用 `Overlay` + 自绘卡片，
//! 且只在有浮层打开时组合内容。

use std::cell::RefCell;

use compose::layout::{
    Alignment, Arrangement, Box, Canvas, Clickable, Column, CrossAxisAlignment, DrawBuilder,
    Modifier, Policy, Row, Spacer, add_node, dispatch_click_at, last_pointer_global,
    node_abs_rect, with_content_scope,
};
use compose::material::{IconName, glass_spec, icon, theme_colors};
use compose::prelude::Color;
use compose::runtime::{MutableState, mutable_state_of};
use compose::ui::window::Overlay;
use compose::material::widgets::{BareTextField, GlassOrBg, Text, set_on_submit};

use super::{ctl, icons, theme};
use crate::fs::ops::ConflictPolicy;
use crate::i18n::t;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, ClipKind, MainLazy};

const CARD_W: f32 = 460.0;
const BTN_H: f32 = 32.0;
const LABEL_W: f32 = 92.0;

/// 当前打开的浮层（属性优先，其次冲突，最后永久删除确认）。
#[derive(Clone, Copy)]
enum Layer {
    None,
    Props,
    OpenWith,
    Conflict,
    Purge(usize),
}

static OPEN_WITH_SEARCH: MainLazy<RefCell<Option<MutableState<String>>>> =
    MainLazy::new(|| RefCell::new(None));

// 使用固定 key，避免为 Overlay 的开关状态再引入额外状态容器。
const K_CARD: u64 = 0x464D_0001;
const K_TOAST: u64 = 0x464D_0002;
const K_PROGRESS: u64 = 0x464D_0003;

fn open_with_search_st() -> MutableState<String> {
    OPEN_WITH_SEARCH.with(|s| {
        let mut s = s.borrow_mut();
        *s.get_or_insert_with(|| mutable_state_of(String::new()))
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
    let open = !matches!(which, Layer::None);
    Overlay(K_CARD, open, move || {
        Clickable(
            Modifier::new().fill_max_size().no_indication(),
            // 点卡片外等于按 Esc：唯一状态源是模型，下一次重组会按 `layer()` 复原。
            move || {
                dispatch(Intent::Escape);
            },
            move || {
                let dark = theme_colors().is_dark();
                Canvas(Modifier::new().fill_max_size(), move |b, x, y, w, h| {
                    b.fill_rect(
                        x,
                        y,
                        w,
                        h,
                        Color::rgba(0.0, 0.0, 0.0, if dark { 0.32 } else { 0.18 }),
                    );
                });
                match which {
                    Layer::Props => props_card(),
                    Layer::OpenWith => open_with_card(),
                    Layer::Conflict => conflict_card(),
                    Layer::Purge(n) => purge_card(n),
                    Layer::None => {}
                }
            },
        );
    });
    progress_dialog();
    toast_layer();
}

/// 居中卡片骨架。
fn card(h: f32, content: impl Fn() + 'static) {
    let colors = theme_colors();
    Box(
        GlassOrBg(
            Modifier::new().align(Alignment::Center).size(CARD_W, h),
            glass_spec(),
            colors.surface,
            theme::R_CARD,
        )
        .shadow(6.0, theme::R_CARD, Color::rgba(0.0, 0.0, 0.0, 0.10))
        .border(1.0, colors.outline_variant, theme::R_CARD),
        Alignment::TopStart,
        content,
    );
}

fn heading(title: String, sub: String) {
    let colors = theme_colors();
    Column(
        Modifier::new()
            .fill_max_width()
            .padding_ltrb(22.0, 18.0, 22.0, 4.0),
        Arrangement::Start,
        CrossAxisAlignment::Start,
        move || {
            Text(&title, theme::subtitle(colors.on_surface), Modifier::new());
            if !sub.is_empty() {
                Text(
                    &sub,
                    theme::caption(colors.on_surface_variant),
                    Modifier::new().padding_ltrb(0.0, 4.0, 0.0, 0.0),
                );
            }
        },
    );
}

/// 「标签 — 值」一行。
fn kv(label: String, value: String) {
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
            ctl::clip_text(
                &value,
                theme::body(colors.on_surface),
                CARD_W - 44.0 - LABEL_W,
                0,
                Modifier::new().height(22.0),
            );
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
    let type_text = p.type_text.clone();
    let location = p
        .path
        .parent()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.volume.clone());
    let mut rows: Vec<(String, String)> = vec![
        (t("位置"), location),
        (
            t("大小"),
            format!("{}（{} 字节）", p.size_text, p.size_bytes),
        ),
        (t("创建时间"), p.created.clone()),
        (t("修改时间"), p.modified.clone()),
        (t("访问时间"), p.accessed.clone()),
        (t("属性"), p.attrs.clone()),
        (t("所有者"), p.owner.clone()),
        (t("权限"), p.permissions.clone()),
        (t("完整路径"), p.full_path.clone()),
    ];
    if p.total_bytes > 0 {
        rows.push((
            t("卷"),
            format!("{} · {} 可用，共 {}", p.volume, p.free_text, p.total_text),
        ));
    }
    card(440.0, move || {
        let title = title.clone();
        let type_text = type_text.clone();
        let rows = rows.clone();
        Column(
            Modifier::new().fill_max_size(),
            Arrangement::Start,
            CrossAxisAlignment::Stretch,
            move || {
                let type_text = type_text.clone();
                heading(title.clone(), t("属性"));
                Row(
                    Modifier::new()
                        .fill_max_width()
                        .padding_ltrb(22.0, 4.0, 22.0, 8.0),
                    Arrangement::Start,
                    CrossAxisAlignment::Center,
                    move || {
                        let type_text = type_text.clone();
                        icons::entry_icon(glyph, 30.0, Modifier::new());
                        Text(
                            type_text,
                            theme::body(colors.on_surface_variant),
                            Modifier::new().padding_ltrb(10.0, 0.0, 0.0, 0.0),
                        );
                    },
                );
                for (label, value) in rows.clone() {
                    kv(label, value);
                }
                Spacer(Modifier::new().weight(1.0, false));
                Row(
                    Modifier::new()
                        .fill_max_width()
                        .padding_ltrb(22.0, 10.0, 22.0, 16.0),
                    Arrangement::End,
                    CrossAxisAlignment::Center,
                    move || {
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

    card(460.0, move || {
        let apps = apps.clone();
        let default_id = default_id.clone();
        let ext = ext.clone();
        let title = title.clone();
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
                let title = title.clone();
                let sub = sub.clone();
                let search = search.clone();
                heading(title, sub);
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
                        open_with_checkbox(set_default, supported);
                        let label = if supported {
                            t("设为默认")
                        } else {
                            t("设为默认（同类文件）")
                        };
                        Text(
                            &label,
                            theme::body(if supported {
                                colors.on_surface
                            } else {
                                colors.on_surface_variant.with_alpha(0.55)
                            }),
                            Modifier::new().padding_ltrb(8.0, 0.0, 0.0, 0.0),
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

fn open_with_checkbox(on: bool, enabled: bool) {
    let colors = theme_colors();
    let mark = if on { colors.primary } else { colors.outline };
    let bg = if on { colors.primary } else { Color::TRANSPARENT };
    let fg = if enabled {
        colors.on_primary
    } else {
        colors.on_primary.with_alpha(0.5)
    };
    ctl::pressable(
        Modifier::new()
            .size(18.0, 18.0)
            .background(bg, 3.0)
            .border(1.0, mark, 3.0),
        3.0,
        enabled,
        move || dispatch(Intent::SetOpenWithDefault(!on)),
        move || {
            if on {
                icon(IconName::Check, 12.0, fg, Modifier::new());
            }
        },
    );
}

// ══════════════════════════════ 冲突 ══════════════════════════════

fn conflict_card() {
    let colors = theme_colors();
    let items = state::conflict_entries();
    let total = items.len();
    let shown: Vec<(String, String)> = items
        .iter()
        .take(4)
        .map(|(a, b)| (file_label(a), file_label(b)))
        .collect();
    let more = total.saturating_sub(shown.len());
    card(272.0, move || {
        let shown = shown.clone();
        Column(
            Modifier::new().fill_max_size(),
            Arrangement::Start,
            CrossAxisAlignment::Stretch,
            move || {
                let shown = shown.clone();
                heading(
                    t("目标中存在具有相同名称的项目"),
                    format!("{total} {}", t("项冲突。选择将应用于所有冲突项。")),
                );
                Column(
                    Modifier::new()
                        .fill_max_width()
                        .padding_ltrb(22.0, 6.0, 22.0, 0.0),
                    Arrangement::Start,
                    CrossAxisAlignment::Stretch,
                    move || {
                        for (a, b) in shown.clone() {
                            Row(
                                Modifier::new().fill_max_width().height(24.0),
                                Arrangement::Start,
                                CrossAxisAlignment::Center,
                                move || {
                                    icon(
                                        IconName::Warning,
                                        13.0,
                                        colors.on_surface_variant,
                                        Modifier::new(),
                                    );
                                    ctl::clip_text(
                                        &a,
                                        theme::body(colors.on_surface_variant),
                                        150.0,
                                        0,
                                        Modifier::new().padding_ltrb(8.0, 0.0, 0.0, 0.0),
                                    );
                                    icon(
                                        IconName::ChevronRight,
                                        11.0,
                                        colors.on_surface_variant,
                                        Modifier::new(),
                                    );
                                    ctl::clip_text(
                                        &b,
                                        theme::body(colors.on_surface),
                                        190.0,
                                        0,
                                        Modifier::new().padding_ltrb(6.0, 0.0, 0.0, 0.0),
                                    );
                                },
                            );
                        }
                        if more > 0 {
                            Text(
                                &format!("{} {more} {}", t("以及另外"), t("项")),
                                theme::caption(colors.on_surface_variant),
                                Modifier::new().padding_ltrb(21.0, 2.0, 0.0, 0.0),
                            );
                        }
                    },
                );
                Spacer(Modifier::new().weight(1.0, false));
                Row(
                    Modifier::new()
                        .fill_max_width()
                        .padding_ltrb(22.0, 8.0, 22.0, 16.0),
                    Arrangement::End,
                    CrossAxisAlignment::Center,
                    move || {
                        button(t("跳过"), 84.0, false, || {
                            dispatch(Intent::ResolveConflict(ConflictPolicy::Skip))
                        });
                        Spacer(Modifier::new().width(8.0));
                        button(t("覆盖"), 84.0, false, || {
                            dispatch(Intent::ResolveConflict(ConflictPolicy::Overwrite))
                        });
                        Spacer(Modifier::new().width(8.0));
                        button(t("保留两者"), 92.0, true, || {
                            dispatch(Intent::ResolveConflict(ConflictPolicy::KeepBoth))
                        });
                        Spacer(Modifier::new().width(8.0));
                        // 取消 = 放弃这次粘贴，什么都不做（与 Esc / 点遮罩一致）。
                        button(t("取消"), 76.0, false, || {
                            dispatch(Intent::CancelConflict)
                        });
                    },
                );
            },
        );
    });
}

fn file_label(p: &std::path::Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

// ══════════════════════════════ 永久删除确认 ══════════════════════════════

fn purge_card(n: usize) {
    let colors = theme_colors();
    card(172.0, move || {
        Column(
            Modifier::new().fill_max_size(),
            Arrangement::Start,
            CrossAxisAlignment::Stretch,
            move || {
                heading(
                    format!("{} {n} {}", t("是否要永久删除这"), t("个项目？")),
                    t("项目不进入回收站，删除后无法恢复。"),
                );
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
    });
}

// ══════════════════════════════ 进度 ══════════════════════════════

/// 大文件/文件夹传输的进度对话框。独立浮层，不铺遮罩也不吞点击，
/// 后台每 4 MiB 回投一次字节数，这里只按快照重绘，不阻塞 UI。
pub fn progress_dialog() {
    let p = state::progress_state();
    let open = p.is_some();
    Overlay(K_PROGRESS, open, move || {
        let Some(p) = p.clone() else { return };
        let colors = theme_colors();
        let title = match p.kind {
            ClipKind::Copy => t("正在复制"),
            ClipKind::Cut => t("正在移动"),
        };
        let frac = if p.total > 0 {
            (p.done as f32 / p.total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let pct = format!("{}%", (frac * 100.0).round() as i32);
        let amount = t("%s / %s")
            .replacen("%s", &crate::fs::format::human_size(p.done, false), 1)
            .replacen("%s", &crate::fs::format::human_size(p.total, false), 1);
        let current = p.current.clone();
        let id = p.id;
        let paused = p.paused;
        let status = if paused { t("已暂停") } else { String::new() };
        let acc = theme::accent(colors.is_dark());
        let track = colors.outline_variant;
        // Overlay 的内容根节点不会自动铺满；不铺一层 fill_max_size，card 的居中就没有参照。
        Box(
            Modifier::new().fill_max_size(),
            Alignment::Center,
            move || {
                let title = title.clone();
                let pct = pct.clone();
                let amount = amount.clone();
                let current = current.clone();
                let status = status.clone();
                card(220.0, move || {
                    let title = title.clone();
                    let pct = pct.clone();
                    let amount = amount.clone();
                    let current = current.clone();
                    let status = status.clone();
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
                });
            },
        );
    });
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
    fn open_with_card_draws_title_and_apps() {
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
            MaterialTheme(ColorScheme::light(), || {
                open_with_card();
            });
        });
        perform_layout(root.clone(), Constraints::tight(800.0, 600.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        let cmds = draw_tree(root);

        assert!(cmds
            .iter()
            .any(|c| matches!(c, DrawCmd::Text { text, .. } if text == "打开方式")));
        assert!(cmds
            .iter()
            .any(|c| matches!(c, DrawCmd::Text { text, .. } if text == "文本编辑器")));

        state::with_model(|m| m.open_with = None);
    }
}
