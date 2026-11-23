//! 预览面板（右侧）与 Space 快速查看浮层。
//!
//! 内容取自 `state::preview_meta()`：图标/图片/文本首段都在焦点变化时一次性算好，
//! 组合期只读缓存，绝不在绘制里做 IO。

use std::path::PathBuf;

use compose::layout::{
    Alignment, Arrangement, Box, Canvas, Clickable, Column, CrossAxisAlignment, DrawBuilder,
    Modifier, Policy, Row, Spacer, add_node, viewport_size, with_content_scope,
};
use compose::material::{IconName, glass_spec, theme_colors};
use compose::prelude::Color;
use compose::ui::window::Overlay;
use compose::material::widgets::{GlassOrBg, Image, ImageSource, Text};

use super::{ctl, icons, theme};
use crate::fs::entry::Glyph;
use crate::fs::format;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, PreviewMeta};

// 固定 Overlay key：显隐完全由 model 的 quick_look 决定。
// 注意不能和 dialogs 的 K_PROGRESS 撞号，否则关闭预览会把进度对话框一起注销。
const QL_KEY: u64 = 0x464D_0004;

// ══════════════════════════════ 预览面板 ══════════════════════════════

pub fn pane() {
    let colors = theme_colors();
    let id = add_node(
        Policy::Column {
            arrangement: Arrangement::Start,
            cross: CrossAxisAlignment::Stretch,
        },
        GlassOrBg(
            Modifier::new()
                .width(theme::PREVIEW_W)
                .fill_max_height()
                .padding_ltrb(14.0, 12.0, 14.0, 12.0),
            glass_spec(),
            colors.surface_container_low,
            0.0,
        )
        .VerticalScroll(),
    );
    with_content_scope(id, move || match state::preview_meta() {
        None => {
            Text(
                "选中一项即可预览",
                theme::caption(colors.on_surface_variant),
                Modifier::new().padding_ltrb(0.0, 8.0, 0.0, 0.0),
            );
        }
        Some(m) => preview_of(&m),
    });
}

fn preview_of(m: &PreviewMeta) {
    let colors = theme_colors();
    let inner = theme::PREVIEW_W - 28.0;
    let name = file_label(&m.path);
    let sub = if m.size_text.is_empty() {
        m.type_name.clone()
    } else {
        format!("{} · {}", m.type_name, m.size_text)
    };
    let date = format::format_mtime_full(m.mtime);
    let image = m.image.clone();
    let text = m.text.clone();
    let glyph = m.kind;
    let path_label = short_path(&m.path);
    Column(
        Modifier::new().fill_max_width(),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            let image = image.clone();
            match &image {
                Some(p) => Image(
                    Modifier::new().size(inner, (inner * 0.62).min(220.0)),
                    ImageSource::File(p.clone()),
                ),
                None => {
                    icons::entry_icon(
                        glyph,
                        68.0,
                        Modifier::new().padding_ltrb(0.0, 26.0, 0.0, 26.0),
                    );
                }
            }
            Text(
                name.clone(),
                theme::subtitle(colors.on_surface),
                Modifier::new().padding_ltrb(0.0, 10.0, 0.0, 0.0),
            );
            Text(
                sub.clone(),
                theme::caption(colors.on_surface_variant),
                Modifier::new().padding_ltrb(0.0, 3.0, 0.0, 0.0),
            );
            Text(
                date.clone(),
                theme::caption(colors.on_surface_variant),
                Modifier::new().padding_ltrb(0.0, 1.0, 0.0, 0.0),
            );
            Spacer(Modifier::new().height(12.0));
            ctl::hdiv();
            Spacer(Modifier::new().height(12.0));
            match text.clone() {
                Some(t) => text_block(&t, inner, 9),
                None => {
                    let label = path_label.clone();
                    Row(
                        Modifier::new()
                            .fill_max_width()
                            .padding_ltrb(0.0, 4.0, 0.0, 0.0),
                        Arrangement::Start,
                        CrossAxisAlignment::Center,
                        move || {
                            ctl::clip_text(
                                &label,
                                theme::caption(colors.on_surface_variant),
                                inner,
                                0,
                                Modifier::new().height(20.0),
                            );
                        },
                    );
                }
            }
        },
    );
}

/// 文本预览：一个 Canvas 画前 `lines` 行，超出的行不画（面板本身可滚动）。
fn text_block(text: &str, w: f32, lines: usize) {
    let colors = theme_colors();
    let st = theme::mono(colors.on_surface_variant);
    let body = text.to_string();
    let id = add_node(
        Policy::Leaf,
        Modifier::new()
            .fill_max_width()
            .height((lines.min(400) as f32) * theme::line_height(&st)),
    );
    id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, _w, _h| {
        let lh = theme::line_height(&st);
        let mut drawn = 0usize;
        for line in body.lines() {
            if drawn >= lines {
                b.draw_text(x, y + drawn as f32 * lh, "…", &st, w);
                break;
            }
            let shown = theme::ellipsize(line, &st, w);
            b.draw_text(x, y + drawn as f32 * lh, &shown, &st, w);
            drawn += 1;
        }
    }));
}

// ══════════════════════════════ 快速查看 ══════════════════════════════

pub fn quick_look_layer() {
    let path = state::quick_look_path();
    let open = path.is_some();
    let shown = path.clone();
    Overlay(QL_KEY, open, move || {
        let shown = shown.clone();
        Clickable(
            Modifier::new().fill_max_size().no_indication(),
            move || {
                if state::quick_look_path().is_some() {
                    dispatch(Intent::QuickLook);
                }
            },
            move || {
                let colors = theme_colors();
                let dark = colors.is_dark();
                Canvas(Modifier::new().fill_max_size(), move |b, x, y, w, h| {
                    b.fill_rect(
                        x,
                        y,
                        w,
                        h,
                        Color::rgba(0.0, 0.0, 0.0, if dark { 0.42 } else { 0.26 }),
                    );
                });
                let Some(p) = shown.clone() else { return };
                quick_look_card(p);
            },
        );
    });
}

fn quick_look_card(path: PathBuf) {
    let colors = theme_colors();
    let (vw, vh) = viewport_size();
    let w = (vw - 160.0).clamp(360.0, 980.0);
    let h = (vh - 140.0).clamp(300.0, 760.0);
    let name = file_label(&path);
    let is_dir = path.is_dir();
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let glyph = if is_dir {
        Glyph::Folder
    } else {
        crate::fs::entry::glyph_of(&ext, false)
    };
    let picture = !is_dir && glyph == Glyph::Picture;
    let text = if !is_dir && !picture && glyph != Glyph::Unknown {
        Some(snippet(&path))
    } else {
        None
    };
    let image = picture.then(|| path.clone());
    let meta = format!(
        "{} · {}",
        if is_dir {
            "文件夹".to_string()
        } else {
            crate::fs::entry::type_name_of(&ext)
        },
        size_text(&path, is_dir)
    );
    Box(
        GlassOrBg(
            Modifier::new().align(Alignment::Center).size(w, h),
            glass_spec(),
            colors.surface,
            theme::R_CARD,
        )
        .shadow(10.0, theme::R_CARD, Color::rgba(0.0, 0.0, 0.0, 0.16))
        .border(1.0, colors.outline_variant, theme::R_CARD),
        Alignment::TopStart,
        move || {
            let name = name.clone();
            let meta = meta.clone();
            let image = image.clone();
            let text = text.clone();
            let path_label = short_path(&path);
            Column(
                Modifier::new().fill_max_size(),
                Arrangement::Start,
                CrossAxisAlignment::Stretch,
                move || {
                    let name = name.clone();
                    let meta = meta.clone();
                    let image = image.clone();
                    let text = text.clone();
                    let path_label = path_label.clone();
                    Row(
                        Modifier::new()
                            .fill_max_width()
                            .height(40.0)
                            .padding_ltrb(14.0, 0.0, 8.0, 0.0),
                        Arrangement::Start,
                        CrossAxisAlignment::Center,
                        move || {
                            icons::entry_icon(glyph, 16.0, Modifier::new());
                            ctl::clip_text(
                                &name,
                                theme::body_bold(colors.on_surface),
                                w - 130.0,
                                0,
                                Modifier::new()
                                    .height(40.0)
                                    .padding_ltrb(8.0, 0.0, 0.0, 0.0),
                            );
                            ctl::clip_text(
                                &meta,
                                theme::caption(colors.on_surface_variant),
                                150.0,
                                2,
                                Modifier::new().height(40.0),
                            );
                            Spacer(Modifier::new().weight(1.0, false));
                            ctl::icon_button(IconName::Close, 28.0, true, || {
                                dispatch(Intent::QuickLook)
                            });
                        },
                    );
                    add_node(
                        Policy::Leaf,
                        Modifier::new()
                            .fill_max_width()
                            .height(1.0)
                            .background(colors.outline_variant, 0.0),
                    );
                    if let Some(p) = image.clone() {
                        Box(
                            Modifier::new()
                                .weight(1.0, true)
                                .padding_ltrb(24.0, 24.0, 24.0, 24.0),
                            Alignment::Center,
                            move || {
                                Image(
                                    Modifier::new().fill_max_size(),
                                    ImageSource::File(p.clone()),
                                );
                            },
                        );
                    } else if let Some(t) = text.clone() {
                        let id = add_node(
                            Policy::Leaf,
                            Modifier::new()
                                .weight(1.0, true)
                                .padding_ltrb(24.0, 18.0, 24.0, 18.0),
                        );
                        id.borrow_mut().draw =
                            Some(Box::new(move |b: &mut DrawBuilder, x, y, cw, ch| {
                                let st = theme::mono(colors.on_surface);
                                let lh = theme::line_height(&st);
                                for (i, line) in t.lines().enumerate() {
                                    let ly = y + i as f32 * lh;
                                    if ly > y + ch {
                                        break;
                                    }
                                    b.draw_text(x, ly, line, &st, cw);
                                }
                            }));
                    } else {
                        Column(
                            Modifier::new().weight(1.0, true),
                            Arrangement::Center,
                            CrossAxisAlignment::Center,
                            move || {
                                let path_label = path_label.clone();
                                icons::entry_icon(glyph, 96.0, Modifier::new());
                                Text(
                                    path_label.clone(),
                                    theme::caption(colors.on_surface_variant),
                                    Modifier::new().padding_ltrb(0.0, 14.0, 0.0, 0.0),
                                );
                            },
                        );
                    }
                },
            );
        },
    );
}

// ══════════════════════════════ 小工具 ══════════════════════════════

fn file_label(p: &std::path::Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

fn short_path(p: &std::path::Path) -> String {
    let t = p.to_string_lossy().into_owned();
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= 64 {
        return t;
    }
    format!("…{}", chars[chars.len() - 63..].iter().collect::<String>())
}

fn size_text(p: &std::path::Path, is_dir: bool) -> String {
    if is_dir {
        String::from("—")
    } else {
        std::fs::metadata(p)
            .map(|m| format::human_size(m.len(), false))
            .unwrap_or_else(|_| "—".to_string())
    }
}

fn snippet(p: &std::path::Path) -> String {
    state::preview_snippet(p)
}
