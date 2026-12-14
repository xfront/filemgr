//! 轻量图标：文件夹/文档等用 DrawCmd 现画的 Fluent 分色图标（对齐 dev-o），
//! 真实系统图标（exe/deb/图片等）就绪时优先，未就绪回退矢量，不留空白。

use rustmp::material3::prelude::currentColorScheme;
use rustmp::runtime::prelude::currentComposer;
use rustmp::runtime::runtime::{Color, DrawCmd};

use crate::fs::entry::Glyph;

use super::widgets;

/// 常用字形，按语义命名便于调用处保持可读。
pub const FOLDER: &str = "▰";
pub const FILE: &str = "▤";
pub const IMAGE: &str = "▧";
pub const VIDEO: &str = "▶";
pub const AUDIO: &str = "♪";
pub const ARCHIVE: &str = "▣";
pub const CODE: &str = "{ }";
pub const DRIVE: &str = "▭";
pub const HOME: &str = "⌂";
pub const SEARCH: &str = "⌕";
pub const BACK: &str = "‹";
pub const FORWARD: &str = "›";
pub const UP: &str = "∧";
pub const REFRESH: &str = "↻";
pub const CLOSE: &str = "×";
pub const MINIMIZE: &str = "─";
pub const MAXIMIZE: &str = "□";
pub const MORE: &str = "⋯";
pub const PLAY: &str = "▶";
pub const PAUSE: &str = "❚❚";
pub const STOP: &str = "■";

pub fn glyph(s: &str, x: f32, y: f32, size: f32, color: Color) {
    widgets::text(s, x, y, size, color);
}

pub fn draw_named(name: &str, x: f32, y: f32, size: f32) {
    glyph(name, x, y, size, currentColorScheme().onSurfaceVariant);
}

/// 侧栏导航图标：特殊项用蓝色线性符号；普通目录复用列表的文件夹图标（真实图标优先、
/// 矢量回退），只是尺寸更小。
pub fn nav_icon(name: &str, path: &std::path::Path, x: f32, y: f32, size: f32) {
    let blue: Color = [0.15, 0.45, 0.85, 1.0];
    let glyph = match name {
        "主页" => "⌂",
        "回收站" => {
            draw_glyph(Glyph::Trash, x, y, size);
            return;
        }
        "快速访问" => "★",
        "桌面" => "▣",
        "下载" => "⇩",
        "文档" => "▤",
        "图片" => "▧",
        "音乐" => "♪",
        "视频" => "▶",
        "此电脑" => "▭",
        _ => {
            // 普通目录走和中间视图同一套图标，未解码时回退到同一矢量文件夹。
            entry_icon_for_path(path, true, x, y, size);
            return;
        }
    };
    widgets::text(glyph, x, y, size, blue);
}

// ══════════════════════════ 矢量图标绘制原语 ══════════════════════════

fn hex(value: u32) -> Color {
    [
        ((value >> 16) & 0xFF) as f32 / 255.0,
        ((value >> 8) & 0xFF) as f32 / 255.0,
        (value & 0xFF) as f32 / 255.0,
        1.0,
    ]
}

fn rect(x: f32, y: f32, w: f32, h: f32, color: Color) {
    currentComposer().draw(DrawCmd::Rect { x, y, width: w, height: h, color });
}

fn rrect(x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
    currentComposer().draw(DrawCmd::RRect { x, y, width: w, height: h, radius, color });
}

fn path(points: &[(f32, f32)], color: Color) {
    currentComposer().draw(DrawCmd::Path {
        points: points.to_vec(),
        closed: true,
        fill: Some(color),
        stroke: None,
        strokeWidth: 0.0,
    });
}

fn line(x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Color) {
    currentComposer().draw(DrawCmd::Path {
        points: vec![(x0, y0), (x1, y1)],
        closed: false,
        fill: None,
        stroke: Some(color),
        strokeWidth: width,
    });
}

/// 文件夹：跟随主题强调色，前片用主色、后片用同色系暗调。
fn folder(x: f32, y: f32, s: f32) {
    folder_wh(x, y, s, s);
}

/// 非方形文件夹：`w`/`h` 直接控制整体宽高，形状对齐参考图：顶部斜角后片 +
/// 与后片同宽的前片，整体占满 `w×h`，避免前片比后片窄导致视觉偏窄。
fn folder_wh(x: f32, y: f32, w: f32, h: f32) {
    let p = currentColorScheme().primary;
    let front = p;
    let back = [p[0] * 0.72, p[1] * 0.72, p[2] * 0.72, 1.0];
    let r = (w.min(h) * 0.05).max(1.0);
    // 顶部 tab：左对齐，右边缘斜切到全宽，接近参考图的折角。
    path(
        &[
            (x, y),
            (x + w * 0.28, y),
            (x + w * 0.37, y + h * 0.18),
            (x, y + h * 0.18),
        ],
        back,
    );
    // 后片主体与下方前片同宽；前片覆盖后片，只露出顶部一条和圆角边缘。
    rrect(x, y + h * 0.18, w, h * 0.82, r, back);
    rrect(x, y + h * 0.28, w, h * 0.72, r, front);
}

/// 纸张 + 顶部折角 + 底部色条 + 微型类型标签。
fn doc(x: f32, y: f32, s: f32, badge: Color, label: &str) {
    let page = hex(0xFCFCFC);
    let edge = hex(0xBFC4CA);
    rrect(x + s * 0.16, y + s * 0.06, s * 0.68, s * 0.88, s * 0.07, page);
    // 描边用四条细边近似，避免依赖 stroke rrect 原语；折角仍需 Path 填充。
    let bw = (s * 0.025).max(0.6);
    rect(x + s * 0.16, y + s * 0.06, s * 0.68, bw, edge);
    rect(x + s * 0.16, y + s * 0.94 - bw, s * 0.68, bw, edge);
    rect(x + s * 0.16, y + s * 0.06, bw, s * 0.88, edge);
    rect(x + s * 0.84 - bw, y + s * 0.06, bw, s * 0.88, edge);
    path(
        &[
            (x + s * 0.62, y + s * 0.06),
            (x + s * 0.84, y + s * 0.28),
            (x + s * 0.62, y + s * 0.28),
        ],
        hex(0xE6E9ED),
    );
    let line_color = hex(0xD5D9DE);
    for i in 0..3 {
        let ly = y + s * (0.42 + i as f32 * 0.11);
        line(x + s * 0.27, ly, x + s * 0.73, ly, (s * 0.035).max(1.0), line_color);
    }
    rrect(x + s * 0.16, y + s * 0.72, s * 0.68, s * 0.22, s * 0.05, badge);
    if !label.is_empty() {
        widgets::text_in(label, x + s * 0.16, y + s * 0.72, s * 0.68, s * 0.22,
            (s * 0.17).max(6.0), [1.0, 1.0, 1.0, 1.0]);
    }
}

fn drive(x: f32, y: f32, s: f32) {
    rrect(x + s * 0.08, y + s * 0.28, s * 0.84, s * 0.44, s * 0.08, hex(0xB9BEC6));
    rrect(x + s * 0.08, y + s * 0.56, s * 0.84, s * 0.16, s * 0.05, hex(0x8E949E));
    rect(x + s * 0.16, y + s * 0.47, s * 0.06, s * 0.06, hex(0x4CC2FF));
    rect(x + s * 0.34, y + s * 0.48, s * 0.48, s * 0.04, hex(0xF6F8FA));
}

fn media(x: f32, y: f32, s: f32, tint: Color, picture: bool) {
    rrect(x + s * 0.10, y + s * 0.16, s * 0.80, s * 0.68, s * 0.08, tint);
    if picture {
        rect(x + s * 0.20, y + s * 0.62, s * 0.16, s * 0.14, hex(0xE9F5F6));
        path(
            &[
                (x + s * 0.18, y + s * 0.70),
                (x + s * 0.42, y + s * 0.42),
                (x + s * 0.62, y + s * 0.64),
                (x + s * 0.74, y + s * 0.54),
                (x + s * 0.80, y + s * 0.70),
            ],
            hex(0xCDEAEC),
        );
    } else {
        path(
            &[
                (x + s * 0.44, y + s * 0.36),
                (x + s * 0.44, y + s * 0.64),
                (x + s * 0.66, y + s * 0.50),
            ],
            [1.0, 1.0, 1.0, 1.0],
        );
    }
}

fn exec(x: f32, y: f32, s: f32) {
    rrect(x + s * 0.10, y + s * 0.16, s * 0.80, s * 0.68, s * 0.08, hex(0x4A5568));
    rect(x + s * 0.16, y + s * 0.24, s * 0.68, s * 0.36, hex(0x1E2733));
    line(x + s * 0.24, y + s * 0.34, x + s * 0.40, y + s * 0.44, s * 0.05, hex(0x6BE38A));
    line(x + s * 0.40, y + s * 0.44, x + s * 0.24, y + s * 0.54, s * 0.05, hex(0x6BE38A));
    line(x + s * 0.46, y + s * 0.54, x + s * 0.66, y + s * 0.54, s * 0.05, hex(0xDCE3EA));
}

/// 按类型分派矢量图标。
pub fn draw_glyph(g: Glyph, x: f32, y: f32, size: f32) {
    let s = size;
    match g {
        Glyph::Folder => folder(x, y, size),
        Glyph::Drive | Glyph::Disk => drive(x, y, size),
        Glyph::Document => doc(x, y, size, hex(0x5A7CB8), "DOC"),
        Glyph::Text => doc(x, y, size, hex(0x8A8A8A), "TXT"),
        Glyph::Code => doc(x, y, size, hex(0x3B7D6E), "</>"),
        Glyph::Pdf => doc(x, y, size, hex(0xD0463B), "PDF"),
        Glyph::Word => doc(x, y, size, hex(0x2B579A), "W"),
        Glyph::Excel => doc(x, y, size, hex(0x217346), "X"),
        Glyph::Ppt => doc(x, y, size, hex(0xD04432), "P"),
        Glyph::Font => doc(x, y, size, hex(0x6A5ACD), "A"),
        Glyph::Archive => doc(x, y, size, hex(0xC98A2E), "ZIP"),
        Glyph::Deb => doc(x, y, size, hex(0xA80030), "DEB"),
        Glyph::Picture => media(x, y, size, hex(0x4FA3A5), true),
        Glyph::Music => media(x, y, size, hex(0xB05FA0), false),
        Glyph::Video => media(x, y, size, hex(0x7A6BD8), false),
        Glyph::Exec => exec(x, y, size),
        Glyph::Network => doc(x, y, size, hex(0x5A8DD6), ""),
        Glyph::Home => {
            path(&[(x + s * 0.1, y + s * 0.48), (x + s * 0.5, y + s * 0.14), (x + s * 0.9, y + s * 0.48)], hex(0x5B8DEF));
            rrect(x + s * 0.2, y + s * 0.46, s * 0.6, s * 0.38, s * 0.05, hex(0x5B8DEF));
            rect(x + s * 0.42, y + s * 0.6, s * 0.16, s * 0.24, hex(0xFFFFFF));
        }
        Glyph::Desktop | Glyph::Computer => computer(x, y, size),
        Glyph::Download => {
            line(x + s * 0.5, y + s * 0.16, x + s * 0.5, y + s * 0.6, s * 0.11, hex(0x3C8DDB));
            path(&[(x + s * 0.28, y + s * 0.5), (x + s * 0.72, y + s * 0.5), (x + s * 0.5, y + s * 0.76)], hex(0x3C8DDB));
            rect(x + s * 0.16, y + s * 0.8, s * 0.68, s * 0.08, hex(0x3C8DDB));
        }
        Glyph::Trash => {
            rrect(x + s * 0.44, y + s * 0.18, s * 0.12, s * 0.1, s * 0.03, hex(0x7A828C));
            rrect(x + s * 0.16, y + s * 0.28, s * 0.68, s * 0.1, s * 0.03, hex(0x7A828C));
            rrect(x + s * 0.22, y + s * 0.36, s * 0.56, s * 0.48, s * 0.05, hex(0x9AA0A6));
            for i in 0..3 {
                rect(x + s * (0.36 + 0.14 * i as f32), y + s * 0.42, s * 0.05, s * 0.34, hex(0xE8EAED));
            }
        }
        Glyph::Unknown => doc(x, y, size, hex(0x9AA0A6), ""),
    }
}

/// 非方形绘制：文件夹按 `w×h` 直接决定整体宽高，其余字形等比 contain，
/// 保持原有比例不拉伸。
pub fn draw_glyph_wh(g: Glyph, x: f32, y: f32, w: f32, h: f32) {
    if g == Glyph::Folder {
        folder_wh(x, y, w, h);
        return;
    }
    let s = w.min(h);
    draw_glyph(g, x + (w - s) * 0.5, y + (h - s) * 0.5, s);
}

fn computer(x: f32, y: f32, s: f32) {
    let frame = hex(0x7A828C);
    rrect(x + s * 0.06, y + s * 0.14, s * 0.62, s * 0.44, s * 0.05, frame);
    rect(x + s * 0.10, y + s * 0.18, s * 0.54, s * 0.34, hex(0x4FA3E3));
    rect(x + s * 0.32, y + s * 0.58, s * 0.08, s * 0.11, frame);
    rrect(x + s * 0.22, y + s * 0.69, s * 0.28, s * 0.05, s * 0.02, frame);
    rrect(x + s * 0.74, y + s * 0.40, s * 0.20, s * 0.44, s * 0.04, frame);
    rect(x + s * 0.80, y + s * 0.45, s * 0.05, s * 0.05, hex(0x4CC2FF));
}

/// 扩展名 → 字形，集中一处避免回退与预览映射漂移。
fn glyph_of_ext(ext: &str) -> Glyph {
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" => Glyph::Picture,
        "mp4" | "mkv" | "avi" | "webm" | "mov" => Glyph::Video,
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => Glyph::Music,
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" => Glyph::Archive,
        "pdf" => Glyph::Pdf,
        "rs" | "py" | "js" | "ts" | "c" | "cpp" | "sh" | "java" => Glyph::Code,
        "exe" | "msi" | "appimage" => Glyph::Exec,
        "txt" | "md" | "log" => Glyph::Text,
        _ => Glyph::Unknown,
    }
}

/// 只有路径与目录标记时的矢量回退（属性对话框等）。
pub fn entry_icon_at(is_dir: bool, ext: &str, is_link: bool, x: f32, y: f32, size: f32) {
    let g = if is_dir { Glyph::Folder } else { glyph_of_ext(ext) };
    draw_glyph(g, x, y, size);
    if is_link {
        link_badge(x, y, size);
    }
}

/// 快捷方式角标：左下角白底蓝折箭头（对齐目标截图）。
fn link_badge(x: f32, y: f32, s: f32) {
    let badge = (s * 0.32).max(5.0);
    let bx = x;
    let by = y + s - badge;
    let cell = badge / 12.0;
    rect(bx, by, badge, badge, hex(0xE9E9E9));
    rect(bx + cell, by + cell, badge - cell * 2.0, badge - cell * 2.0, hex(0xFFFFFF));
    let px = |v: f32| bx + v * cell;
    let py = |v: f32| by + v * cell;
    path(
        &[
            (px(4.0), py(2.0)), (px(9.0), py(2.0)), (px(9.0), py(7.0)),
            (px(5.0), py(7.0)), (px(5.0), py(11.0)), (px(4.0), py(11.0)),
            (px(4.0), py(10.0)), (px(3.0), py(10.0)), (px(3.0), py(6.0)),
            (px(4.0), py(6.0)),
        ],
        hex(0x35639B),
    );
}

pub fn entry_icon(e: &crate::fs::entry::FsEntry, x: f32, y: f32, size: f32) {
    entry_icon_wh(e, x, y, size, size);
}

/// 非方形节点版本：网格视图用更高更窄的图标区域绘制条目。
pub fn entry_icon_wh(e: &crate::fs::entry::FsEntry, x: f32, y: f32, w: f32, h: f32) {
    let glyph = glyph_for(e);
    if !e.virtual_item {
        let icon = crate::fs::shell_icon::icon_for_path(&e.path)
            .or_else(|| if e.is_link { crate::fs::shell_icon::icon_for_shortcut(&e.path) } else { None });
        if super::image::draw_icon_wh(icon, x, y, w, h) {
            return;
        }
    }
    draw_glyph_wh(glyph, x, y, w, h);
    if e.is_link {
        link_badge(x, y, w.min(h));
    }
}

/// 只有路径与目录标记时复用同一套图标（属性对话框等）。
pub fn entry_icon_for_path(path: &std::path::Path, is_dir: bool, x: f32, y: f32, size: f32) {
    if super::image::draw_icon(crate::fs::shell_icon::icon_for_path(path), x, y, size) {
        return;
    }
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    entry_icon_at(is_dir, &ext, false, x, y, size);
}

/// 供预览元数据复用的类型字形映射（与列表图标保持一致）。
pub fn glyph_for(e: &crate::fs::entry::FsEntry) -> Glyph {
    if e.is_dir {
        Glyph::Folder
    } else {
        glyph_of_ext(e.ext.as_str())
    }
}
