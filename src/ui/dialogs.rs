//! 对话框层：属性、冲突、永久删除确认、进度与 Toast。
//!
//! 不用库里的 `Dialog`：它的定位依赖锚点 NodeId，重组后锚点可能失效。这里统一用
//! `Overlay` + 自绘卡片，且只在有浮层打开时组合内容。

use std::cell::RefCell;

use compose::layout::{
    Alignment, Arrangement, Box, Canvas, Clickable, Column, CrossAxisAlignment, DrawBuilder,
    Modifier, Policy, Row, Spacer, add_node,
};
use compose::material::{IconName, icon, theme_colors};
use compose::prelude::Color;
use compose::runtime::{mutableStateOf, with_rt_pub, MutableState};
use compose::ui::window::{Overlay, RememberOverlayKey};
use compose_material::widgets::Text;

use crate::fs::ops::ConflictPolicy;
use crate::state;
use super::{ctl, icons, theme};

const CARD_W: f32 = 460.0;
const BTN_H: f32 = 32.0;
const LABEL_W: f32 = 92.0;

/// 当前打开的浮层（属性优先，其次冲突，最后永久删除确认）。
#[derive(Clone, Copy)]
enum Layer {
    None,
    Props,
    Conflict,
    Purge(usize),
}

thread_local! {
    static OPEN: RefCell<Option<MutableState<bool>>> = const { RefCell::new(None) };
    static TOAST: RefCell<Option<MutableState<bool>>> = const { RefCell::new(None) };
    static KEYS: RefCell<[Option<u64>; 2]> = const { RefCell::new([None; 2]) };
}

const K_CARD: usize = 0;
const K_TOAST: usize = 1;

fn open_st() -> MutableState<bool> {
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let st = *o.get_or_insert_with(|| mutableStateOf(false));
        st
    })
}

fn toast_st() -> MutableState<bool> {
    TOAST.with(|o| {
        let mut o = o.borrow_mut();
        let st = *o.get_or_insert_with(|| mutableStateOf(false));
        st
    })
}

fn dkey(i: usize) -> u64 {
    KEYS.with(|k| {
        let mut k = k.borrow_mut();
        *k[i].get_or_insert_with(RememberOverlayKey)
    })
}

fn layer() -> Layer {
    if state::props_path().is_some() {
        Layer::Props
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
    let open = !matches!(which, Layer::None);
    let st = open_st();
    st.set(open);
    let k = dkey(K_CARD);
    let is_open = st.get();
    Overlay(k, is_open, move || {
        Clickable(
            Modifier::new().fill_max_size().no_indication(),
            // 点卡片外等于按 Esc：只改本地 `open_st` 会被下一次重组按 `layer()` 重置回去。
            move || {
                state::escape();
            },
            move || {
                let dark = theme_colors().is_dark();
                Canvas(Modifier::new().fill_max_size(), move |b, x, y, w, h| {
                    b.fill_rect(x, y, w, h, Color::rgba(0.0, 0.0, 0.0, if dark { 0.6 } else { 0.4 }));
                });
                match which {
                    Layer::Props => props_card(),
                    Layer::Conflict => conflict_card(),
                    Layer::Purge(n) => purge_card(n),
                    Layer::None => {}
                }
            },
        );
    });
    toast_layer();
}

/// 居中卡片骨架。
fn card(h: f32, content: impl Fn() + 'static) {
    let colors = theme_colors();
    Box(
        Modifier::new()
            .align(Alignment::Center)
            .size(CARD_W, h)
            .background(colors.Surface, theme::R_CARD)
            .shadow(18.0, theme::R_CARD, Color::rgba(0.0, 0.0, 0.0, 0.3))
            .border(1.0, colors.outline_variant, theme::R_CARD),
        Alignment::TopStart,
        content,
    );
}

fn heading(title: String, sub: String) {
    let colors = theme_colors();
    Column(
        Modifier::new().fill_max_width().padding_ltrb(22.0, 18.0, 22.0, 4.0),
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
        Modifier::new().fill_max_width().padding_ltrb(22.0, 2.0, 22.0, 2.0),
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
    let bg = if primary { theme::accent(dark) } else { colors.surface_container_high };
    let fg = if primary { colors.on_primary } else { colors.on_surface };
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
            ctl::clip_text(&label, theme::body(fg), w - 14.0, 1, Modifier::new().height(BTN_H));
        },
    );
}

// ══════════════════════════════ 属性 ══════════════════════════════

fn props_card() {
    let Some(p) = state::props_snapshot() else { return };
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
        ("位置".into(), location),
        ("大小".into(), format!("{}（{} 字节）", p.size_text, p.size_bytes)),
        ("创建时间".into(), p.created.clone()),
        ("修改时间".into(), p.modified.clone()),
        ("访问时间".into(), p.accessed.clone()),
        ("属性".into(), p.attrs.clone()),
        ("完整路径".into(), p.full_path.clone()),
    ];
    if p.total_bytes > 0 {
        rows.push((
            "卷".into(),
            format!("{} · {} 可用，共 {}", p.volume, p.free_text, p.total_text),
        ));
    }
    card(388.0, move || {
        let title = title.clone();
        let type_text = type_text.clone();
        let rows = rows.clone();
        Column(
            Modifier::new().fill_max_size(),
            Arrangement::Start,
            CrossAxisAlignment::Stretch,
            move || {
                let type_text = type_text.clone();
                heading(title.clone(), "属性".to_string());
                Row(
                    Modifier::new().fill_max_width().padding_ltrb(22.0, 4.0, 22.0, 8.0),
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
                    Modifier::new().fill_max_width().padding_ltrb(22.0, 10.0, 22.0, 16.0),
                    Arrangement::End,
                    CrossAxisAlignment::Center,
                    move || {
                        button("确定".into(), 88.0, true, || state::close_props());
                    },
                );
            },
        );
    });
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
                    "目标中存在具有相同名称的项目".into(),
                    format!("{total} 项冲突。选择将应用于所有冲突项。"),
                );
                Column(
                    Modifier::new().fill_max_width().padding_ltrb(22.0, 6.0, 22.0, 0.0),
                    Arrangement::Start,
                    CrossAxisAlignment::Stretch,
                    move || {
                        for (a, b) in shown.clone() {
                            Row(
                                Modifier::new().fill_max_width().height(24.0),
                                Arrangement::Start,
                                CrossAxisAlignment::Center,
                                move || {
                                    icon(IconName::Warning, 13.0, colors.on_surface_variant, Modifier::new());
                                    ctl::clip_text(&a, theme::body(colors.on_surface_variant), 150.0, 0, Modifier::new().padding_ltrb(8.0, 0.0, 0.0, 0.0));
                                    icon(IconName::ChevronRight, 11.0, colors.on_surface_variant, Modifier::new());
                                    ctl::clip_text(&b, theme::body(colors.on_surface), 190.0, 0, Modifier::new().padding_ltrb(6.0, 0.0, 0.0, 0.0));
                                },
                            );
                        }
                        if more > 0 {
                            Text(
                                &format!("以及另外 {more} 项"),
                                theme::caption(colors.on_surface_variant),
                                Modifier::new().padding_ltrb(21.0, 2.0, 0.0, 0.0),
                            );
                        }
                    },
                );
                Spacer(Modifier::new().weight(1.0, false));
                Row(
                    Modifier::new().fill_max_width().padding_ltrb(22.0, 8.0, 22.0, 16.0),
                    Arrangement::End,
                    CrossAxisAlignment::Center,
                    move || {
                        button("跳过".into(), 84.0, false, || {
                            state::resolve_conflict(ConflictPolicy::Skip)
                        });
                        Spacer(Modifier::new().width(8.0));
                        button("覆盖".into(), 84.0, false, || {
                            state::resolve_conflict(ConflictPolicy::Overwrite)
                        });
                        Spacer(Modifier::new().width(8.0));
                        button("保留两者".into(), 92.0, true, || {
                            state::resolve_conflict(ConflictPolicy::KeepBoth)
                        });
                        Spacer(Modifier::new().width(8.0));
                        // 取消 = 放弃这次粘贴，什么都不做（与 Esc / 点遮罩一致）。
                        button("取消".into(), 76.0, false, state::cancel_conflict);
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
                    format!("是否要永久删除这 {n} 个项目？"),
                    "项目不进入回收站，删除后无法恢复。".into(),
                );
                Row(
                    Modifier::new().fill_max_width().padding_ltrb(22.0, 8.0, 22.0, 0.0),
                    Arrangement::Start,
                    CrossAxisAlignment::Center,
                    move || {
                        icon(IconName::Delete, 22.0, colors.on_surface_variant, Modifier::new());
                        Text(
                            &format!("{n} 个项目"),
                            theme::body(colors.on_surface),
                            Modifier::new().padding_ltrb(10.0, 0.0, 0.0, 0.0),
                        );
                    },
                );
                Spacer(Modifier::new().weight(1.0, false));
                Row(
                    Modifier::new().fill_max_width().padding_ltrb(22.0, 10.0, 22.0, 16.0),
                    Arrangement::End,
                    CrossAxisAlignment::Center,
                    move || {
                        button("删除".into(), 88.0, true, || state::answer_purge(true));
                        Spacer(Modifier::new().width(8.0));
                        button("取消".into(), 88.0, false, || state::answer_purge(false));
                    },
                );
            },
        );
    });
}

// ══════════════════════════════ 进度 ══════════════════════════════

/// 列表区底部的复制/移动进度条（贴在内容区，不挡视线）。
pub fn progress_bar(p: &(u64, u64, String)) {
    let colors = theme_colors();
    let (done, total, current) = (p.0, p.1, p.2.clone());
    let frac = if total > 0 { (done as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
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
                Modifier::new().height(20.0).padding_ltrb(8.0, 0.0, 0.0, 0.0),
            );
            let bar = add_node(Policy::Leaf, Modifier::new().weight(1.0, true).height(6.0));
            let acc = theme::accent(colors.is_dark());
            let track = colors.outline_variant;
            with_rt_pub(move |rt| {
                rt.nodes[bar.index()].draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, _h| {
                    b.fill_rrect(x, y, w, 6.0, 3.0, track);
                    if frac > 0.0 {
                        b.fill_rrect(x, y, (w * frac).max(6.0), 6.0, 3.0, acc);
                    }
                }));
            });
            ctl::clip_text(
                &pct,
                theme::caption(colors.on_surface_variant),
                44.0,
                2,
                Modifier::new().height(20.0).padding_ltrb(8.0, 0.0, 0.0, 0.0),
            );
        },
    );
}

// ══════════════════════════════ Toast ══════════════════════════════

fn toast_layer() {
    let text = state::toast_text();
    let st = toast_st();
    st.set(text.is_some());
    let open = st.get();
    let k = dkey(K_TOAST);
    Overlay(k, open, move || {
        let Some(msg) = text.clone() else { return };
        let colors = theme_colors();
        let w = (theme::text_width(&msg, &theme::body(colors.on_surface)) + 34.0)
            .clamp(140.0, 540.0);
        Clickable(
            Modifier::new().fill_max_size().no_indication(),
            // 点横幅即关闭：只改本地 st 会被下一次重组按 `text.is_some()` 重置回去。
            move || {
                state::dismiss_toast();
            },
            move || {
                let msg = msg.clone();
                Box(
                    Modifier::new().fill_max_size(),
                    Alignment::BottomCenter,
                    move || {
                        let id = add_node(
                            Policy::Leaf,
                            Modifier::new()
                                .size(w, 38.0)
                                .offset(0.0, -44.0)
                                .background(colors.surface_container_high, 6.0)
                                .border(1.0, colors.outline_variant, 6.0)
                                .shadow(8.0, 6.0, Color::rgba(0.0, 0.0, 0.0, 0.24)),
                        );
                        with_rt_pub(|rt| {
                            let txt = msg.clone();
                            rt.nodes[id.index()].draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, cw, ch| {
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
                        });
                    },
                );
            },
        );
    });
}
