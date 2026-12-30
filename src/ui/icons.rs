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

/// 侧栏已知文件夹的矢量字形。按路径匹配而非界面文案，语言切换后仍然正确；
/// 不用 Unicode 几何/符号字符，避免 Windows 系统字体缺字形时显示成缺字方框。
fn nav_glyph(path: &std::path::Path) -> Option<Glyph> {
    use crate::fs::places;
    if path == std::path::Path::new(places::TRASH_VIRTUAL) {
        return Some(Glyph::Trash);
    }
    if path == std::path::Path::new(places::THIS_PC) {
        return Some(Glyph::Computer);
    }
    if places::same_path(&places::home_path(), path) {
        return Some(Glyph::Home);
    }
    places::quick_access()
        .into_iter()
        .find(|(_, p)| places::same_path(p, path))
        .map(|(kf, _)| kf.glyph())
}

/// 侧栏导航图标：主页/回收站/快速访问里的已知文件夹与标签页共用同一套矢量字形；
/// 普通目录复用列表的文件夹图标（真实图标优先、矢量回退），只是尺寸更小。
pub fn nav_icon(path: &std::path::Path, x: f32, y: f32, size: f32) {
    if let Some(g) = nav_glyph(path) {
        draw_glyph(g, x, y, size);
    } else {
        entry_icon_for_path(path, true, x, y, size);
    }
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

/// 窗口最大化 / 还原图标的方框几何 `(x, y, size)`，相对按钮左上角。
/// `maximized=false` 单个居中方框（最大化）；`true` 两个错开叠放的小方框（Win11 还原图标）。
/// 用矢量描边替代 `□` 字符：部分字体把它渲染成同心双框，看起来像叠放的 2 个正方形。
fn maximize_icon_rects(size: f32, maximized: bool) -> Vec<(f32, f32, f32)> {
    let cx = size / 2.0;
    let cy = size / 2.0;
    if !maximized {
        let s = 11.0_f32;
        vec![(cx - s / 2.0, cy - s / 2.0, s)]
    } else {
        // 后框偏右上、前框偏左下，错开 2px，各 9×9（对齐 Win11 还原按钮）。
        let s = 9.0_f32;
        let off = 2.0_f32;
        vec![
            (cx - s / 2.0 + off, cy - s / 2.0 - off, s),
            (cx - s / 2.0 - off, cy - s / 2.0 + off, s),
        ]
    }
}

/// 窗口控制图标统一以按钮中心为基准绘制（10px 跨度、1px 线宽），
/// 不再依赖字符字形的 ascent，保证最小化 / 最大化 / 关闭三者垂直对齐。
const WIN_CTRL_HALF: f32 = 5.0;

#[derive(Clone, Copy, Debug)]
pub enum WindowControl {
    Minimize,
    Maximize(bool),
    Close,
}

/// 三种窗口控制图标的线段几何 `(起点, 终点)`，相对按钮左上角，全部关于中心对称。
fn window_control_lines(ctl: WindowControl, size: f32) -> Vec<((f32, f32), (f32, f32))> {
    let (cx, cy) = (size / 2.0, size / 2.0);
    let h = WIN_CTRL_HALF;
    match ctl {
        WindowControl::Minimize => vec![((cx - h, cy), (cx + h, cy))],
        WindowControl::Maximize(maximized) => maximize_icon_rects(size, maximized)
            .into_iter()
            .flat_map(|(rx, ry, s)| {
                [
                    ((rx, ry), (rx + s, ry)),
                    ((rx + s, ry), (rx + s, ry + s)),
                    ((rx + s, ry + s), (rx, ry + s)),
                    ((rx, ry + s), (rx, ry)),
                ]
            })
            .collect(),
        WindowControl::Close => vec![
            ((cx - h, cy - h), (cx + h, cy + h)),
            ((cx - h, cy + h), (cx + h, cy - h)),
        ],
    }
}

fn draw_window_control(ctl: WindowControl, x: f32, y: f32, size: f32, color: Color) {
    for ((x0, y0), (x1, y1)) in window_control_lines(ctl, size) {
        line(x + x0, y + y0, x + x1, y + y1, 1.0, color);
    }
}

/// 最小化：按钮中心的一条水平细线。
pub fn window_minimize_icon(x: f32, y: f32, size: f32, color: Color) {
    draw_window_control(WindowControl::Minimize, x, y, size, color);
}

/// 窗口最大化 / 还原图标：用矢量细线描边，按真实最大化状态切换两态。
pub fn window_maximize_icon(x: f32, y: f32, size: f32, maximized: bool, color: Color) {
    draw_window_control(WindowControl::Maximize(maximized), x, y, size, color);
}

/// 关闭：按钮中心的两条对角细线。
pub fn window_close_icon(x: f32, y: f32, size: f32, color: Color) {
    draw_window_control(WindowControl::Close, x, y, size, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximize_icon_is_single_square_and_restore_is_two_offset_squares() {
        let normal = maximize_icon_rects(28.0, false);
        assert_eq!(normal.len(), 1);
        let (x, y, s) = normal[0];
        assert_eq!((x, y, s), (8.5, 8.5, 11.0));
        // 居中于 28×28 按钮。
        assert!((x + s / 2.0 - 14.0).abs() < 0.01);
        assert!((y + s / 2.0 - 14.0).abs() < 0.01);

        let restored = maximize_icon_rects(28.0, true);
        assert_eq!(restored.len(), 2);
        // 两个方框错开而非同心：右上框与左下框坐标不同。
        assert_ne!(restored[0], restored[1]);
        assert!(restored[0].0 > restored[1].0 && restored[0].1 < restored[1].1);
        assert_eq!(restored[0].2, 9.0);
        assert_eq!(restored[1].2, 9.0);
    }

    #[test]
    fn window_controls_share_vertical_center() {
        for ctl in [
            WindowControl::Minimize,
            WindowControl::Maximize(false),
            WindowControl::Maximize(true),
            WindowControl::Close,
        ] {
            let segs = window_control_lines(ctl, 28.0);
            let ys: Vec<f32> = segs.iter().flat_map(|(a, b)| [a.1, b.1]).collect();
            let min_y = ys.iter().copied().fold(f32::MAX, f32::min);
            let max_y = ys.iter().copied().fold(f32::MIN, f32::max);
            // 上下边界关于 14（按钮中心）对称，三者垂直对齐。
            assert!((min_y + max_y - 28.0).abs() < 0.01, "{ctl:?} 未垂直居中");
        }
    }

    #[test]
    fn nav_glyph_matches_known_folders_by_path() {
        use crate::fs::places::{self, KnownFolder};
        assert_eq!(nav_glyph(std::path::Path::new(places::TRASH_VIRTUAL)), Some(Glyph::Trash));
        assert_eq!(nav_glyph(std::path::Path::new(places::THIS_PC)), Some(Glyph::Computer));
        assert_eq!(nav_glyph(&places::home_path()), Some(Glyph::Home));
        for (kf, path) in places::quick_access() {
            assert_eq!(nav_glyph(&path), Some(kf.glyph()), "{:?}", kf);
        }
        assert_eq!(nav_glyph(std::path::Path::new("/nonexistent/nav_icon_test")), None);
        assert_eq!(KnownFolder::Music.glyph(), Glyph::Music);
    }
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

/// 实心圆（多边形近似，避免依赖圆角矩形的半径钳制语义）。
fn circle(cx: f32, cy: f32, r: f32, color: Color) {
    const N: usize = 40;
    let pts: Vec<(f32, f32)> = (0..N)
        .map(|i| {
            let a = i as f32 * std::f32::consts::TAU / N as f32;
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect();
    path(&pts, color);
}

/// 扇形环（CD 反光高光）：圆心 `cx,cy`，半径内外 `r0..r1`，角度 `a0..a1`。
fn arc_band(cx: f32, cy: f32, r0: f32, r1: f32, a0: f32, a1: f32, color: Color) {
    const N: usize = 12;
    let mut pts = Vec::with_capacity(N * 2 + 2);
    for i in 0..=N {
        let a = a0 + (a1 - a0) * i as f32 / N as f32;
        pts.push((cx + r1 * a.cos(), cy + r1 * a.sin()));
    }
    for i in (0..=N).rev() {
        let a = a0 + (a1 - a0) * i as f32 / N as f32;
        pts.push((cx + r0 * a.cos(), cy + r0 * a.sin()));
    }
    path(&pts, color);
}

/// 圆形光盘（.iso / 光驱）：银灰盘面 + 柔和彩虹光泽 + 中心孔。
fn disc(x: f32, y: f32, s: f32) {
    let (cx, cy) = (x + s * 0.5, y + s * 0.5);
    let r = s * 0.44;
    circle(cx, cy, r, hex(0xB7C1CE));
    circle(cx, cy, r * 0.96, hex(0xD2DAE4));
    // 斜向淡彩反光，覆盖较宽弧度，模拟 CD/DVD 的柔和光泽而非硬边扇形。
    arc_band(cx, cy, r * 0.34, r * 0.94, -1.9, -0.3, hex(0xBFD8EE));
    arc_band(cx, cy, r * 0.34, r * 0.94, -0.3, 1.1, hex(0xD8CFE9));
    arc_band(cx, cy, r * 0.34, r * 0.94, 1.1, 2.0, hex(0xC5E0DA));
    // 中心塑料环与透光孔。
    circle(cx, cy, r * 0.28, hex(0xEEF2F7));
    circle(cx, cy, r * 0.16, hex(0x8A94A0));
    circle(cx, cy, r * 0.10, hex(0xF7F9FB));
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

/// 文档色条：devicons 品牌色优先（压暗保白字可读），无匹配时用类型默认色。
fn doc_badge(brand: Option<Color>, fallback: Color) -> Color {
    brand.map(super::devicon::readable_badge).unwrap_or(fallback)
}

/// 按类型分派矢量图标（无文件上下文，用类型默认色）。
pub fn draw_glyph(g: Glyph, x: f32, y: f32, size: f32) {
    draw_glyph_branded(g, None, x, y, size);
}

/// 按类型分派矢量图标；`brand` 为 devicons 品牌色，仅作用于文档类色条，形状不变。
pub fn draw_glyph_branded(g: Glyph, brand: Option<Color>, x: f32, y: f32, size: f32) {
    let s = size;
    match g {
        Glyph::Folder => folder(x, y, size),
        Glyph::Drive => drive(x, y, size),
        Glyph::Disk => disc(x, y, size),
        Glyph::Document => doc(x, y, size, doc_badge(brand, hex(0x5A7CB8)), "DOC"),
        Glyph::Text => doc(x, y, size, doc_badge(brand, hex(0x8A8A8A)), "TXT"),
        Glyph::Code => doc(x, y, size, doc_badge(brand, hex(0x3B7D6E)), "</>"),
        Glyph::Pdf => doc(x, y, size, doc_badge(brand, hex(0xD0463B)), "PDF"),
        Glyph::Word => doc(x, y, size, doc_badge(brand, hex(0x2B579A)), "W"),
        Glyph::Excel => doc(x, y, size, doc_badge(brand, hex(0x217346)), "X"),
        Glyph::Ppt => doc(x, y, size, doc_badge(brand, hex(0xD04432)), "P"),
        Glyph::Font => doc(x, y, size, doc_badge(brand, hex(0x6A5ACD)), "A"),
        Glyph::Archive => doc(x, y, size, doc_badge(brand, hex(0xC98A2E)), "ZIP"),
        Glyph::Deb => doc(x, y, size, doc_badge(brand, hex(0xA80030)), "DEB"),
        Glyph::Picture => media(x, y, size, hex(0x4FA3A5), true),
        Glyph::Music => media(x, y, size, hex(0xB05FA0), false),
        Glyph::Video => media(x, y, size, hex(0x7A6BD8), false),
        Glyph::Exec => exec(x, y, size),
        Glyph::Network => doc(x, y, size, doc_badge(brand, hex(0x5A8DD6)), ""),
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
        Glyph::Unknown => doc(x, y, size, doc_badge(brand, hex(0x9AA0A6)), ""),
    }
}

/// 非方形绘制：文件夹按 `w×h` 直接决定整体宽高，其余字形等比 contain，
/// 保持原有比例不拉伸。
pub fn draw_glyph_wh(g: Glyph, x: f32, y: f32, w: f32, h: f32) {
    draw_glyph_wh_branded(g, None, x, y, w, h);
}

pub fn draw_glyph_wh_branded(g: Glyph, brand: Option<Color>, x: f32, y: f32, w: f32, h: f32) {
    if g == Glyph::Folder {
        folder_wh(x, y, w, h);
        return;
    }
    let s = w.min(h);
    draw_glyph_branded(g, brand, x + (w - s) * 0.5, y + (h - s) * 0.5, s);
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

/// 扩展名 → 字形，统一委托 `fs::entry::glyph_of`（列表/预览/回退共用一套分类）。
fn glyph_of_ext(ext: &str) -> Glyph {
    crate::fs::entry::glyph_of(ext, false)
}

/// 只有路径与目录标记时的矢量回退（属性对话框等）；devicons 品牌色优先。
pub fn entry_icon_at(is_dir: bool, ext: &str, is_link: bool, x: f32, y: f32, size: f32) {
    entry_icon_at_named(is_dir, ext, ext, is_link, x, y, size);
}

/// 同时带文件名与扩展名的矢量回退：文件名用于命中 devicons 的文件名分类
/// （如 `Cargo.toml`、`Dockerfile`），扩展名决定矢量形状。
fn entry_icon_at_named(
    is_dir: bool,
    name: &str,
    ext: &str,
    is_link: bool,
    x: f32,
    y: f32,
    size: f32,
) {
    let g = if is_dir { Glyph::Folder } else { glyph_of_ext(ext) };
    let brand = if is_dir { None } else { super::devicon::brand_color(name) };
    draw_glyph_branded(g, brand, x, y, size);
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
        let drawn = if e.is_dir {
            super::image::draw_icon_tinted_wh(icon, currentColorScheme().primary, x, y, w, h)
        } else {
            super::image::draw_icon_wh(icon, x, y, w, h)
        };
        if drawn {
            return;
        }
    }
    let brand = if e.is_dir { None } else { super::devicon::brand_color(&e.name) };
    draw_glyph_wh_branded(glyph, brand, x, y, w, h);
    if e.is_link {
        link_badge(x, y, w.min(h));
    }
}

/// 只有路径与目录标记时复用同一套图标（属性对话框等）；目录按主题色染色。
pub fn entry_icon_for_path(path: &std::path::Path, is_dir: bool, x: f32, y: f32, size: f32) {
    let icon = crate::fs::shell_icon::icon_for_path(path);
    let drawn = if is_dir {
        super::image::draw_icon_tinted_wh(icon, currentColorScheme().primary, x, y, size, size)
    } else {
        super::image::draw_icon(icon, x, y, size)
    };
    if drawn {
        return;
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    entry_icon_at_named(is_dir, name, &ext, false, x, y, size);
}

/// 供预览元数据复用的类型字形映射（与列表图标保持一致）。
pub fn glyph_for(e: &crate::fs::entry::FsEntry) -> Glyph {
    if e.is_dir {
        Glyph::Folder
    } else {
        glyph_of_ext(e.ext.as_str())
    }
}
