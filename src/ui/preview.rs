//! 预览面板（右侧）与 Space 快速查看浮层。
//!
//! 内容取自 `state::preview_meta()`：图标/图片/文本首段都在焦点变化时一次性算好，
//! 组合期只读缓存，绝不在绘制里做 IO。

use std::path::PathBuf;

use compose::layout::{
    Alignment, Arrangement, Box, Canvas, Clickable, Column, CrossAxisAlignment, DrawBuilder,
    Modifier, Policy, Row, Spacer, add_node, viewport_size, with_content_scope,
};
use compose::material::{IconName, glass_spec, icon, theme_colors};
use compose::prelude::Color;
use compose::runtime::{mutable_state_of, remember};
use compose::ui::window::Overlay;
use compose::material::widgets::{GlassOrBg, Image, ImageSource, Text};

use super::{ctl, icons, theme};
use crate::fs::entry::Glyph;
use crate::fs::format;
use crate::i18n::t;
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
                .fill_max_width()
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
    let archive = state::archive_preview().filter(|a| a.path == m.path && m.kind == Glyph::Archive);
    let archive_pending = m.kind == Glyph::Archive && archive.is_none();
    let path_label = short_path(&m.path);
    Column(
        Modifier::new().fill_max_width(),
        Arrangement::Start,
        CrossAxisAlignment::Center,
        move || {
            let image = image.clone();
            match &image {
                Some(p) => Image(
                    // Image 内部按原始尺寸等比 contain 居中；这里只给最大可见区域。
                    Modifier::new().fill_max_width().height(240.0),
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
            if let Some(a) = archive.clone() {
                archive_block(&a, 200);
            } else if archive_pending {
                text_block(&t("正在解析压缩包…"), 2);
            } else {
                match text.clone() {
                    Some(body) => text_block(&body, 9),
                    None => {
                        let label = path_label.clone();
                        Row(
                            Modifier::new()
                                .fill_max_width()
                                .padding_ltrb(0.0, 4.0, 0.0, 0.0),
                            Arrangement::Start,
                            CrossAxisAlignment::Center,
                            move || {
                                ctl::clip_text_flex(
                                    &label,
                                    theme::caption(colors.on_surface_variant),
                                    0,
                                    Modifier::new().weight(1.0, true).height(20.0),
                                );
                            },
                        );
                    }
                }
            }
        },
    );
}

/// 文本预览：一个 Canvas 画前 `lines` 行，超出的行不画（面板本身可滚动）。
fn text_block(text: &str, lines: usize) {
    let colors = theme_colors();
    let st = theme::mono(colors.on_surface_variant);
    let body = text.to_string();
    let id = add_node(
        Policy::Leaf,
        Modifier::new()
            .fill_max_width()
            .height((lines.min(400) as f32) * theme::line_height(&st)),
    );
    id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, _h| {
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

#[derive(Clone)]
struct ArchiveRow {
    key: String,
    label: String,
    size: String,
    depth: usize,
    is_dir: bool,
    expanded: bool,
}

/// 与侧栏导航树一致的一行：缩进 + 箭头 + 图标 + 文字，右侧追加大小。
fn archive_row(row: &ArchiveRow, archive_path: &std::path::Path) {
    let colors = theme_colors();
    let hovered = remember(|| mutable_state_of(false));
    let bg = if hovered.get() {
        theme::hover(colors.is_dark())
    } else {
        Color::TRANSPARENT
    };
    let indent = 4.0 + row.depth as f32 * 14.0;
    let id = add_node(
        Policy::Row {
            arrangement: Arrangement::Start,
            cross: CrossAxisAlignment::Center,
        },
        Modifier::new()
            .fill_max_width()
            .height(theme::SIDE_ITEM_H)
            .background(bg, 4.0)
            .padding_ltrb(indent, 0.0, 6.0, 0.0),
    );
    let path = archive_path.to_path_buf();
    let key = row.key.clone();
    let can_toggle = row.is_dir;
    {
        let mut n = id.borrow_mut();
        n.on_click = Some(Box::new(move || {
            if can_toggle {
                state::toggle_archive_node(&path, key.clone());
            }
        }));
        let h = hovered.clone();
        n.hover_handler = Some(Box::new(move |e| h.set(e)));
    }
    let chev = if row.expanded {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    };
    let glyph = if row.is_dir {
        IconName::Folder
    } else {
        IconName::File
    };
    let fg = colors.on_surface_variant;
    let label = row.label.clone();
    let size = row.size.clone();
    with_content_scope(id, move || {
        Box(Modifier::new().width(18.0), Alignment::Center, move || {
            if can_toggle {
                icon(chev, 10.0, fg, Modifier::new());
            }
        });
        Box(Modifier::new().size(16.0, 16.0), Alignment::Center, move || {
            icon(glyph, 16.0, fg, Modifier::new());
        });
        ctl::clip_text_flex(
            &label,
            theme::body(colors.on_surface),
            0,
            Modifier::new()
                .weight(1.0, true)
                .padding_ltrb(15.0, 0.0, 0.0, 0.0),
        );
        Text(
            &size,
            theme::caption(fg),
            Modifier::new().width(80.0).padding_ltrb(0.0, 0.0, 0.0, 0.0),
        );
    });
}

/// 压缩包预览：复用侧栏导航树的外观（箭头 + 图标 + 缩进），独立滚动容器。
fn archive_block(archive: &crate::fs::archive::ArchivePreview, max_rows: usize) {
    let colors = theme_colors();
    let cap = theme::caption(colors.on_surface_variant);
    Text(
        &format!(
            "{} · {} · {}",
            t("压缩包内容"),
            archive.count,
            format::human_size(archive.total, false)
        ),
        cap.clone(),
        Modifier::new().padding_ltrb(0.0, 4.0, 0.0, 4.0),
    );
    if let Some(err) = &archive.error {
        Text(
            &t(err),
            cap,
            Modifier::new().padding_ltrb(0.0, 4.0, 0.0, 0.0),
        );
        return;
    }

    fn collect(
        nodes: &[crate::fs::archive::ArchiveNode],
        prefix: &str,
        depth: usize,
        out: &mut Vec<ArchiveRow>,
        max: usize,
        archive_path: &std::path::Path,
    ) {
        for node in nodes {
            if out.len() >= max {
                return;
            }
            let key = if prefix.is_empty() {
                node.name.clone()
            } else {
                format!("{prefix}/{}", node.name)
            };
            let expanded = node.is_dir && state::archive_node_expanded(archive_path, &key);
            let child_prefix = key.clone();
            out.push(ArchiveRow {
                key,
                label: node.name.clone(),
                size: format::human_size(node.size, false),
                depth,
                is_dir: node.is_dir,
                expanded,
            });
            if expanded {
                collect(
                    &node.children,
                    &child_prefix,
                    depth + 1,
                    out,
                    max,
                    archive_path,
                );
            }
        }
    }

    let archive_path = archive.path.clone();
    let mut rows = Vec::new();
    collect(&archive.nodes, "", 0, &mut rows, max_rows, &archive_path);
    let capped = rows.len() >= max_rows;
    if capped {
        rows.push(ArchiveRow {
            key: String::new(),
            label: if archive.truncated {
                t("仅显示前 20000 项")
            } else {
                t("仅显示前 200 项")
            },
            size: String::new(),
            depth: 0,
            is_dir: false,
            expanded: false,
        });
    }

    let tree_h = (rows.len() as f32 * theme::SIDE_ITEM_H + 8.0).min(360.0).max(theme::SIDE_ITEM_H);
    let tree = add_node(
        Policy::Column {
            arrangement: Arrangement::Start,
            cross: CrossAxisAlignment::Stretch,
        },
        Modifier::new()
            .fill_max_width()
            .height(tree_h)
            .VerticalScroll(),
    );
    let path = archive_path.clone();
    with_content_scope(tree, move || {
        for row in rows.clone() {
            archive_row(&row, &path);
        }
    });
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
