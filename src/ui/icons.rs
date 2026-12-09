//! 文件类型图标 —— 用 Canvas 现画的 Fluent 风格分色图标。
//!
//! 不用位图：图标只有二十来种，矢量绘制零内存占用、任意 DPI 清晰，也能随暗色主题变色。

use compose::layout::{Canvas, DrawBuilder, Modifier, TextStyle};
use compose::material::{theme_colors, ColorScheme};
use compose::prelude::Color;

use crate::fs::entry::{FsEntry, Glyph};
use crate::fs::places;

/// 条目 → 字形。「此电脑」里的卷虽被建模成目录，图标应是磁盘。
pub fn glyph_for(e: &FsEntry) -> Glyph {
    if let Some(g) = e.glyph {
        return g;
    }
    if e.virtual_item && e.is_dir && places::space_of(&e.path).is_some() {
        return Glyph::Drive;
    }
    e.kind()
}

/// 符号链接角标：图标右下角的小圆 + 箭头，颜色跟随主题主色。
pub fn draw_link_badge(
    b: &mut DrawBuilder,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    colors: ColorScheme,
) {
    let s = w.min(h);
    let ox = x + (w - s) * 0.5;
    let oy = y + (h - s) * 0.5;
    let r = (s * 0.19).max(3.0);
    let cx = ox + s * 0.84;
    let cy = oy + s * 0.84;
    b.fill_circle(cx, cy, r, colors.primary);
    let c = colors.on_primary;
    b.line(
        cx - r * 0.5,
        cy + r * 0.5,
        cx + r * 0.55,
        cy - r * 0.55,
        c,
        (r * 0.3).max(1.0),
    );
    b.fill_path(
        &[
            (cx - r * 0.55, cy - r * 0.55),
            (cx + r * 0.65, cy - r * 0.55),
            (cx + r * 0.65, cy + r * 0.65),
        ],
        c,
    );
}

/// 一个图标节点（尺寸由 modifier 决定）。
pub fn entry_icon(g: Glyph, size: f32, modifier: Modifier) {
    // 主题色必须在组合期取好；绘制期 runtime 已被框架借用，不能再读取。
    let colors = theme_colors();
    Canvas(modifier.size(size, size), move |b, x, y, w, h| {
        draw(b, x, y, w, h, g, colors);
    });
}

/// 只有路径时（对话框、侧栏）按扩展名与目录位判定字形。
pub fn glyph_for_path(path: &std::path::Path, is_dir: bool) -> Glyph {
    if is_dir {
        return if places::space_of(path).is_some() && path.parent().is_none() {
            Glyph::Drive
        } else {
            Glyph::Folder
        };
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    crate::fs::entry::glyph_of(&ext, false)
}

/// 直接在已有 DrawBuilder 上画（列表行一个 Canvas 画完整行时用）。
pub fn draw(b: &mut DrawBuilder, x: f32, y: f32, w: f32, h: f32, g: Glyph, colors: ColorScheme) {
    let s = w.min(h);
    let ox = x + (w - s) * 0.5;
    let oy = y + (h - s) * 0.5;
    match g {
        Glyph::Folder => folder(b, ox, oy, s, false, colors),
        Glyph::Drive => drive(b, ox, oy, s),
        Glyph::Disk => disc(b, ox, oy, s),
        Glyph::Home => home(b, ox, oy, s),
        Glyph::Desktop => desktop(b, ox, oy, s),
        Glyph::Computer => computer(b, ox, oy, s),
        Glyph::Download => download(b, ox, oy, s),
        Glyph::Trash => trash(b, ox, oy, s),
        Glyph::Document => doc(b, ox, oy, s, 0x5A7CB8, "DOC"),
        Glyph::Text => doc(b, ox, oy, s, 0x8A8A8A, "TXT"),
        Glyph::Code => doc(b, ox, oy, s, 0x3B7D6E, "</>"),
        Glyph::Archive => archive(b, ox, oy, s),
        Glyph::Exec => exec(b, ox, oy, s),
        Glyph::Pdf => doc(b, ox, oy, s, 0xD0463B, "PDF"),
        Glyph::Word => doc(b, ox, oy, s, 0x2B579A, "W"),
        Glyph::Excel => doc(b, ox, oy, s, 0x217346, "X"),
        Glyph::Ppt => doc(b, ox, oy, s, 0xD04432, "P"),
        Glyph::Font => doc(b, ox, oy, s, 0x6A5ACD, "A"),
        Glyph::Picture => media(b, ox, oy, s, 0x4FA3A5, true),
        Glyph::Music => media(b, ox, oy, s, 0xB05FA0, false),
        Glyph::Video => media(b, ox, oy, s, 0x7A6BD8, false),
        Glyph::Network => network(b, ox, oy, s),
        Glyph::Unknown => doc(b, ox, oy, s, 0x9AA0A6, ""),
    }
}

/// 文件夹正面取主题主色，背面压暗一档；暗色主题稍微提亮正面保持可辨识。
fn folder_colors(colors: ColorScheme) -> (Color, Color) {
    let dark = colors.is_dark();
    let front = colors.primary.mix(Color::WHITE, if dark { 0.08 } else { 0.16 });
    let back = colors.primary.mix(Color::BLACK, if dark { 0.30 } else { 0.22 });
    (back, front)
}

fn folder(b: &mut DrawBuilder, x: f32, y: f32, s: f32, open: bool, colors: ColorScheme) {
    let (back, front) = folder_colors(colors);
    b.fill_rrect(
        x + s * 0.06,
        y + s * 0.22,
        s * 0.44,
        s * 0.16,
        s * 0.05,
        back,
    );
    b.fill_rrect(x + s * 0.06, y + s * 0.3, s * 0.88, s * 0.5, s * 0.07, back);
    if open {
        b.fill_path(
            &[
                (x + s * 0.14, y + s * 0.38),
                (x + s * 0.94, y + s * 0.38),
                (x + s * 0.86, y + s * 0.82),
                (x + s * 0.06, y + s * 0.82),
            ],
            front,
        );
    } else {
        b.fill_rrect(
            x + s * 0.1,
            y + s * 0.38,
            s * 0.8,
            s * 0.42,
            s * 0.06,
            front,
        );
    }
}

fn drive(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    let shell = Color::hex(0xB9BEC6);
    let shell2 = Color::hex(0x8E949E);
    b.fill_rrect(
        x + s * 0.08,
        y + s * 0.28,
        s * 0.84,
        s * 0.44,
        s * 0.08,
        shell,
    );
    b.fill_rrect(
        x + s * 0.08,
        y + s * 0.56,
        s * 0.84,
        s * 0.16,
        s * 0.05,
        shell2,
    );
    b.fill_circle(x + s * 0.22, y + s * 0.5, s * 0.045, Color::hex(0x4CC2FF));
    b.line(
        x + s * 0.34,
        y + s * 0.5,
        x + s * 0.82,
        y + s * 0.5,
        Color::hex(0xF6F8FA),
        s * 0.09,
    );
}

/// 光盘：银灰盘面 + 数据环 + 中心孔，用于光驱与 `.iso` 等映像文件。
fn disc(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    let cx = x + s * 0.5;
    let cy = y + s * 0.5;
    let rim = Color::hex(0x798699);
    let face = Color::hex(0xDCE6F2);
    let ring = Color::hex(0xB9CADF);
    let hole = Color::hex(0x4A5568);
    b.fill_circle(cx, cy, s * 0.44, rim);
    b.fill_circle(cx, cy, s * 0.40, face);
    b.fill_circle(cx, cy, s * 0.27, ring);
    // 一道斜向高光，避免看起来像同心圆靶。
    b.line(
        cx - s * 0.24,
        cy - s * 0.20,
        cx + s * 0.06,
        cy + s * 0.26,
        Color::rgba(1.0, 1.0, 1.0, 0.7),
        s * 0.05,
    );
    b.fill_circle(cx, cy, s * 0.13, hole);
    b.fill_circle(cx, cy, s * 0.06, rim);
}

fn home(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    let c = Color::hex(0x5B8DEF);
    b.fill_path(
        &[
            (x + s * 0.1, y + s * 0.48),
            (x + s * 0.5, y + s * 0.14),
            (x + s * 0.9, y + s * 0.48),
        ],
        c,
    );
    b.fill_rrect(x + s * 0.2, y + s * 0.46, s * 0.6, s * 0.38, s * 0.05, c);
    b.fill_rect(
        x + s * 0.42,
        y + s * 0.6,
        s * 0.16,
        s * 0.24,
        Color::hex(0xFFFFFF),
    );
}

fn desktop(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    let frame = Color::hex(0x7A828C);
    b.fill_rrect(
        x + s * 0.08,
        y + s * 0.2,
        s * 0.84,
        s * 0.48,
        s * 0.06,
        frame,
    );
    b.fill_rect(
        x + s * 0.14,
        y + s * 0.26,
        s * 0.72,
        s * 0.36,
        Color::hex(0x4FA3E3),
    );
    b.fill_rrect(
        x + s * 0.34,
        y + s * 0.7,
        s * 0.32,
        s * 0.08,
        s * 0.03,
        frame,
    );
    b.fill_rect(x + s * 0.22, y + s * 0.78, s * 0.56, s * 0.06, frame);
}

/// 此电脑：显示器 + 立式主机，与「桌面」的纯显示器区分开。
fn computer(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    let frame = Color::hex(0x7A828C);
    b.fill_rrect(x + s * 0.06, y + s * 0.14, s * 0.62, s * 0.44, s * 0.05, frame);
    b.fill_rect(x + s * 0.10, y + s * 0.18, s * 0.54, s * 0.34, Color::hex(0x4FA3E3));
    b.fill_rect(x + s * 0.32, y + s * 0.58, s * 0.08, s * 0.11, frame);
    b.fill_rrect(x + s * 0.22, y + s * 0.69, s * 0.28, s * 0.05, s * 0.02, frame);
    b.fill_rrect(x + s * 0.74, y + s * 0.40, s * 0.20, s * 0.44, s * 0.04, frame);
    b.fill_circle(x + s * 0.84, y + s * 0.46, s * 0.025, Color::hex(0x4CC2FF));
}

fn download(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    let c = Color::hex(0x3C8DDB);
    b.line(
        x + s * 0.5,
        y + s * 0.16,
        x + s * 0.5,
        y + s * 0.6,
        c,
        s * 0.11,
    );
    b.fill_path(
        &[
            (x + s * 0.28, y + s * 0.5),
            (x + s * 0.72, y + s * 0.5),
            (x + s * 0.5, y + s * 0.76),
        ],
        c,
    );
    b.fill_rect(x + s * 0.16, y + s * 0.8, s * 0.68, s * 0.08, c);
}

fn trash(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    let dark = Color::hex(0x7A828C);
    let body = Color::hex(0x9AA0A6);
    let line = Color::hex(0xE8EAED);
    b.fill_rrect(
        x + s * 0.44,
        y + s * 0.18,
        s * 0.12,
        s * 0.1,
        s * 0.03,
        dark,
    );
    b.fill_rrect(
        x + s * 0.16,
        y + s * 0.28,
        s * 0.68,
        s * 0.1,
        s * 0.03,
        dark,
    );
    b.fill_rrect(
        x + s * 0.22,
        y + s * 0.36,
        s * 0.56,
        s * 0.48,
        s * 0.05,
        body,
    );
    for i in 0..3 {
        b.fill_rect(
            x + s * (0.36 + 0.14 * i as f32),
            y + s * 0.42,
            s * 0.05,
            s * 0.34,
            line,
        );
    }
}

/// 纸张 + 底部色条 + 微型类型标签。
fn doc(b: &mut DrawBuilder, x: f32, y: f32, s: f32, badge: u32, label: &str) {
    let page = Color::hex(0xFCFCFC);
    let edge = Color::hex(0xBFC4CA);
    b.fill_rrect(
        x + s * 0.16,
        y + s * 0.06,
        s * 0.68,
        s * 0.88,
        s * 0.07,
        page,
    );
    b.stroke_rrect(
        x + s * 0.16,
        y + s * 0.06,
        s * 0.68,
        s * 0.88,
        s * 0.07,
        edge,
        (s * 0.04).max(1.0),
    );
    b.fill_path(
        &[
            (x + s * 0.62, y + s * 0.06),
            (x + s * 0.84, y + s * 0.28),
            (x + s * 0.62, y + s * 0.28),
        ],
        Color::hex(0xE6E9ED),
    );
    for i in 0..3 {
        let ly = y + s * (0.42 + i as f32 * 0.11);
        b.line(
            x + s * 0.27,
            ly,
            x + s * 0.73,
            ly,
            Color::hex(0xD5D9DE),
            (s * 0.035).max(1.0),
        );
    }
    let col = Color::hex(badge);
    b.fill_rrect(
        x + s * 0.16,
        y + s * 0.72,
        s * 0.68,
        s * 0.22,
        s * 0.05,
        col,
    );
    if !label.is_empty() {
        let st = TextStyle::new()
            .size((s * 0.17).max(6.0))
            .weight(700)
            .color(Color::WHITE);
        let (tw, _) = compose::layout::measure_text_with_measurer(label, &st);
        b.draw_text(x + s * 0.5 - tw * 0.5, y + s * 0.74, label, &st, s);
    }
}

fn archive(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    doc(b, x, y, s, 0xC98A2E, "ZIP");
    let zipc = Color::hex(0x8A6A22);
    for i in 0..3 {
        b.fill_rect(
            x + s * 0.46,
            y + s * (0.12 + i as f32 * 0.1),
            s * 0.08,
            s * 0.06,
            zipc,
        );
    }
}

fn exec(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    b.fill_rrect(
        x + s * 0.1,
        y + s * 0.16,
        s * 0.8,
        s * 0.68,
        s * 0.08,
        Color::hex(0x4A5568),
    );
    b.fill_rect(
        x + s * 0.16,
        y + s * 0.24,
        s * 0.68,
        s * 0.36,
        Color::hex(0x1E2733),
    );
    b.line(
        x + s * 0.24,
        y + s * 0.34,
        x + s * 0.4,
        y + s * 0.44,
        Color::hex(0x6BE38A),
        s * 0.05,
    );
    b.line(
        x + s * 0.4,
        y + s * 0.44,
        x + s * 0.24,
        y + s * 0.54,
        Color::hex(0x6BE38A),
        s * 0.05,
    );
    b.line(
        x + s * 0.46,
        y + s * 0.54,
        x + s * 0.66,
        y + s * 0.54,
        Color::hex(0xDCE3EA),
        s * 0.05,
    );
}

fn network(b: &mut DrawBuilder, x: f32, y: f32, s: f32) {
    let c = Color::hex(0x5A8DD6);
    b.fill_rrect(x + s * 0.1, y + s * 0.18, s * 0.42, s * 0.3, s * 0.05, c);
    b.fill_rrect(x + s * 0.48, y + s * 0.5, s * 0.42, s * 0.3, s * 0.05, c);
}

/// 媒体类：彩色缩略方块 + 中央符号。
fn media(b: &mut DrawBuilder, x: f32, y: f32, s: f32, tint: u32, picture: bool) {
    let col = Color::hex(tint);
    b.fill_rrect(x + s * 0.12, y + s * 0.12, s * 0.76, s * 0.76, s * 0.1, col);
    if picture {
        b.fill_circle(x + s * 0.34, y + s * 0.34, s * 0.07, Color::hex(0xFFF3C4));
        b.fill_path(
            &[
                (x + s * 0.2, y + s * 0.72),
                (x + s * 0.46, y + s * 0.44),
                (x + s * 0.66, y + s * 0.66),
                (x + s * 0.78, y + s * 0.56),
                (x + s * 0.8, y + s * 0.72),
            ],
            Color::hex(0xE9F5F6),
        );
    } else {
        b.fill_circle(
            x + s * 0.5,
            y + s * 0.5,
            s * 0.22,
            Color::rgba(1.0, 1.0, 1.0, 0.92),
        );
        b.fill_path(
            &[
                (x + s * 0.44, y + s * 0.38),
                (x + s * 0.44, y + s * 0.62),
                (x + s * 0.64, y + s * 0.5),
            ],
            col,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_maps_to_disc_glyph() {
        use crate::fs::entry::glyph_of;
        assert_eq!(glyph_of("iso", false), Glyph::Disk);
        assert_eq!(glyph_of("zip", false), Glyph::Archive);
    }

    #[test]
    fn disc_glyph_draws_circles_instead_of_drive_body() {
        use compose::foundation::Constraints;
        use compose::layout::{
            Alignment, DrawCmd, Policy, add_node, create_root_node, draw_tree, perform_layout,
        };
        use compose::runtime::{Composition, Recomposer, advance_frame};

        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(|| {
            let id = add_node(Policy::Leaf, Modifier::new().size(64.0, 64.0));
            id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
                draw(b, x, y, w, h, Glyph::Disk, ColorScheme::light());
            }));
        });
        perform_layout(root.clone(), Constraints::tight(64.0, 64.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        let cmds = draw_tree(root);
        assert!(
            cmds.iter().any(|c| matches!(c, DrawCmd::FillCircle { .. })),
            "光盘应画圆形：{cmds:?}"
        );
        assert!(
            !cmds.iter().any(|c| matches!(c, DrawCmd::FillRRect { .. })),
            "光盘不该再画硬盘机身：{cmds:?}"
        );
    }

    #[test]
    fn computer_glyph_draws_monitor_and_tower() {
        use compose::foundation::Constraints;
        use compose::layout::{
            Alignment, DrawCmd, Policy, add_node, create_root_node, draw_tree, perform_layout,
        };
        use compose::runtime::{Composition, Recomposer, advance_frame};

        let root = create_root_node(Alignment::TopStart);
        let comp = Composition::new(root.clone());
        comp.set_content(|| {
            let id = add_node(Policy::Leaf, Modifier::new().size(64.0, 64.0));
            id.borrow_mut().draw = Some(Box::new(move |b: &mut DrawBuilder, x, y, w, h| {
                draw(b, x, y, w, h, Glyph::Computer, ColorScheme::light());
            }));
        });
        perform_layout(root.clone(), Constraints::tight(64.0, 64.0));
        advance_frame(1.0 / 60.0);
        Recomposer::recompose_pending();
        let cmds = draw_tree(root);
        let rrects = cmds
            .iter()
            .filter(|c| matches!(c, DrawCmd::FillRRect { .. }))
            .count();
        assert!(rrects >= 3, "计算机应画出显示器/底座/主机：{cmds:?}");
        assert!(
            cmds.iter().any(|c| matches!(c, DrawCmd::FillCircle { .. })),
            "主机应有电源指示灯：{cmds:?}"
        );
    }

    #[test]
    fn folder_colors_follow_theme_primary() {
        let violet = folder_colors(ColorScheme::from_seed(Color::hex(0x6750A4), false));
        let ocean = folder_colors(ColorScheme::from_seed(Color::hex(0x00639B), false));
        assert_ne!(violet.0, ocean.0);
        assert_ne!(violet.1, ocean.1);

        let light = folder_colors(ColorScheme::light());
        let dark = folder_colors(ColorScheme::dark());
        assert_ne!(light.0, dark.0);
        assert_ne!(light.1, dark.1);
    }
}
