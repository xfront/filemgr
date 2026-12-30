//! 模态对话框：rustmp 版用半透明遮罩 + 居中卡片直接绘制，按钮走命中矩形。

use std::path::{Path, PathBuf};

use rustmp::material3::prelude::{
    Alignment, Canvas, Column, HorizontalAlignment, HorizontalArrangement, InputField,
    InputFieldState, LayoutBox, Modifier, Row, Snackbar, VerticalAlignment, VerticalArrangement,
    currentColorScheme, mutableStateOf, remember,
};

use crate::fs::format;
use crate::fs::ops::ConflictPolicy;
use crate::mvi::{Intent, dispatch};
use crate::state::{self, ClipKind};

use super::widgets;

const CARD_W: f32 = 560.0;
const CARD_H: f32 = 440.0;

/// 居中对话框画布：用 `LayoutBox(Alignment::Center)` 把卡片定位到窗口中央，
/// 内部全部使用相对卡片原点的局部坐标，零 offset。
fn dialog_canvas(w: f32, h: f32, content: impl FnOnce()) {
    let (vw, vh) = state::viewport();
    LayoutBox(Modifier::new().size(vw, vh), Alignment::Center, |scope| {
        scope.Item(Modifier::new().size(w, h), || {
            Canvas(Modifier::new().size(w, h), |_| content());
        });
    });
}

fn card(x: f32, y: f32, w: f32, h: f32, title: &str) {
    let c = currentColorScheme();
    widgets::rrect(x, y, w, h, 12.0, c.surfaceContainerHigh);
    widgets::text(title, x + 22.0, y + 18.0, 18.0, c.onSurface);
    widgets::divider(x + 16.0, y + 52.0, w - 32.0);
}

fn center() -> (f32, f32, f32, f32) {
    center_sized(CARD_W, CARD_H)
}

fn center_sized(w0: f32, h0: f32) -> (f32, f32, f32, f32) {
    let (vw, vh) = state::viewport();
    let w = w0.min(vw - 32.0).max(280.0);
    let h = h0.min(vh - 32.0).max(220.0);
    ((vw - w) / 2.0, (vh - h) / 2.0, w, h)
}

/// 属性对话框的一组：分栏标题 + 左标签/右取值，返回下一组起点 y。
fn group_rows(x: f32, y: f32, title: &str, rows: &[(String, String)]) -> f32 {
    let c = currentColorScheme();
    widgets::text(title, x + 22.0, y, 12.0, c.primary);
    let mut ry = y + 22.0;
    for (label, value) in rows {
        widgets::text(label, x + 30.0, ry, 12.0, c.onSurfaceVariant);
        widgets::text(value, x + 140.0, ry, 12.0, c.onSurface);
        ry += 22.0;
    }
    ry + 8.0
}

fn dim() {
    let (vw, vh) = state::viewport();
    let c = currentColorScheme();
    widgets::rect(0.0, 0.0, vw, vh, [0.0, 0.0, 0.0, 0.42]);
    let _ = c;
}

fn props_card() {
    let Some(p) = state::props_snapshot() else { return };
    let (_, _, w, h) = center_sized(560.0, 560.0);
    dim();
    let (x, y) = (0.0, 0.0);
    dialog_canvas(w, h, || {
    card(x, y, w, h, &p.title);
    let c = currentColorScheme();
    let t = crate::i18n::t;

    let mut cy = y + 66.0;
    widgets::text(&t("属性"), x + 22.0, cy, 12.0, c.onSurfaceVariant);
    cy += 24.0;
    super::icons::entry_icon_for_path(&p.path, p.is_dir, x + 22.0, cy, 48.0);
    let type_text = if p.count_truncated {
        format!("{}（仅统计前 20000 项）", p.type_text)
    } else {
        p.type_text.clone()
    };
    widgets::text(&type_text, x + 82.0, cy + 14.0, 14.0, c.onSurface);
    cy += 62.0;

    let location = p.path.parent()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.volume.clone());
    let mut basic = vec![
        (t("位置"), location),
        (t("大小"), format!("{}（{} 字节）", p.size_text, p.size_bytes)),
    ];
    if let Some(n) = p.item_count {
        basic.push((t("包含"), format!("{} {}", n, t("个文件"))));
    }
    basic.push((t("属性"), p.attrs.clone()));
    cy = group_rows(x, cy, &t("基本信息"), &basic);

    let detail = vec![
        (t("创建时间"), p.created.clone()),
        (t("修改时间"), p.modified.clone()),
        (t("访问时间"), p.accessed.clone()),
        (t("所有者"), p.owner.clone()),
        (t("权限"), p.permissions.clone()),
        (t("完整路径"), p.full_path.clone()),
    ];
    cy = group_rows(x, cy, &t("详细信息"), &detail);

    if p.total_bytes > 0 {
        let volume = vec![(t("卷"), format!(
            "{} · {} 可用，共 {}", p.volume, p.free_text, p.total_text
        ))];
        cy = group_rows(x, cy, &t("卷信息"), &volume);
    }
    let _ = cy;

    let full_path = p.full_path.clone();
    widgets::button(x + w - 204.0, y + h - 54.0, 92.0, 34.0, &t("复制路径"), false, true, move || {
        dispatch(Intent::CopyPath(Some(PathBuf::from(full_path.clone()))));
    });
    widgets::button(x + w - 104.0, y + h - 54.0, 88.0, 34.0, &t("确定"), true, true,
        || dispatch(Intent::CloseProperties));
    });
}

fn open_with_card() {
    let Some(req) = state::open_with_snapshot() else { return };
    let (_, _, w, h) = center();
    dim();
    let (x, y) = (0.0, 0.0);
    dialog_canvas(w, h, || {
    card(x, y, w, h, &crate::i18n::t("打开方式"));
    let c = currentColorScheme();
    let target = req.paths.first().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    widgets::text(&target, x + 24.0, y + 66.0, 13.0, c.onSurfaceVariant);
    for (i, app) in req.apps.iter().take(10).enumerate() {
        let iy = y + 96.0 + i as f32 * 28.0;
        if i == req.selected {
            widgets::rrect(x + 20.0, iy, w - 40.0, 26.0, 5.0, c.primaryContainer);
        }
        widgets::text(&app.label, x + 30.0, iy + 5.0, 13.0, c.onSurface);
        let idx = i;
        widgets::click(x + 20.0, iy, w - 40.0, 26.0, move || {
            dispatch(Intent::SelectOpenWithApp(idx));
        });
    }
    widgets::button(x + w - 196.0, y + h - 54.0, 84.0, 34.0, &crate::i18n::t("取消"), false, true,
        || dispatch(Intent::CancelOpenWith));
    widgets::button(x + w - 104.0, y + h - 54.0, 84.0, 34.0, &crate::i18n::t("确定"), true, true,
        || dispatch(Intent::ConfirmOpenWith));
    });
}

fn hash_card() {
    let Some(d) = state::hash_snapshot() else { return };
    let (_, _, w, h) = center();
    dim();
    let (x, y) = (0.0, 0.0);
    dialog_canvas(w, h, || {
    card(x, y, w, h, &format!("{} · {}", d.kind.label(), crate::i18n::t("校验和")));
    let c = currentColorScheme();
    widgets::text(&format!("{}/{}", d.rows.len(), d.total), x + 24.0, y + 66.0, 13.0, c.onSurfaceVariant);
    for (i, row) in d.rows.iter().take(10).enumerate() {
        let iy = y + 94.0 + i as f32 * 40.0;
        let name = row.path.file_name().map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| row.path.to_string_lossy().into_owned());
        let value = match &row.value {
            Ok(v) => v.clone(),
            Err(e) => format!("{}: {}", crate::i18n::t("计算失败"), e),
        };
        widgets::text(&name, x + 24.0, iy, 13.0, c.onSurface);
        widgets::text(&value, x + 24.0, iy + 18.0, 12.0, c.onSurfaceVariant);
    }
    let all = d.rows.iter().filter_map(|r| r.value.as_ref().ok())
        .map(|v| v.clone()).collect::<Vec<_>>().join("\n");
    widgets::button(x + w - 290.0, y + h - 54.0, 106.0, 34.0, &crate::i18n::t("复制全部"), false,
        !all.is_empty(), move || dispatch(Intent::CopyText(all.clone())));
    widgets::button(x + w - 104.0, y + h - 54.0, 84.0, 34.0, &crate::i18n::t("关闭"), false, true,
        || dispatch(Intent::CloseHash));
    });
}

fn file_label(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string_lossy().into_owned())
}

fn conflict_parts(p: &Path) -> (String, String) {
    let md = std::fs::metadata(p).ok();
    let size = md.as_ref().map(|m| format::human_size(m.len(), m.is_dir())).unwrap_or_default();
    let time = md
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| format::format_mtime_locale(d.as_millis() as i64))
        .unwrap_or_default();
    (size, time)
}

fn conflict_file_card(
    x: f32, y: f32, w: f32, label: &str, path: &Path,
    size: &str, time: &str, is_dir: bool,
) {
    let c = currentColorScheme();
    widgets::rrect(x, y, w, 88.0, 6.0, c.surfaceContainer);
    widgets::text(label, x + 10.0, y + 8.0, 12.0, c.onSurfaceVariant);
    super::icons::entry_icon_for_path(path, is_dir, x + 10.0, y + 30.0, 32.0);
    widgets::text(&file_label(path), x + 50.0, y + 30.0, 13.0, c.onSurface);
    let size_text = format!("{} {}", crate::i18n::t("大小"), size);
    widgets::text(&size_text, x + 50.0, y + 50.0, 11.0, c.onSurfaceVariant);
    widgets::text(time, x + 50.0, y + 68.0, 11.0, c.onSurfaceVariant);
}

fn conflict_card() {
    let conflicts = state::conflict_entries();
    let Some((src, dst)) = conflicts.first().cloned() else { return };
    let (_, _, w, h) = center_sized(560.0, 560.0);
    dim();
    let (x, y) = (0.0, 0.0);
    dialog_canvas(w, h, || {
    card(x, y, w, h, &crate::i18n::t("文件冲突"));
    let c = currentColorScheme();
    let t = crate::i18n::t;
    let target_name = file_label(&dst);
    let dir = dst.parent().map(file_label).unwrap_or_else(|| t("目标文件夹"));
    let title = format!("{} \"{}\" {}", t("替换"), target_name, t("文件？"));
    let batch = if conflicts.len() > 1 {
        format!(" · 1/{}", conflicts.len())
    } else {
        String::new()
    };
    let desc = format!(
        "\"{}\"{}。{}{}",
        dir, t("中已经存在一个同名的文件"), t("若替换它，将覆盖其内容。"), batch
    );
    let (src_size, src_time) = conflict_parts(&src);
    let (dst_size, dst_time) = conflict_parts(&dst);

    let mut cy = y + 64.0;
    widgets::text("!", x + 22.0, cy, 26.0, c.error);
    widgets::text(&title, x + 58.0, cy + 2.0, 15.0, c.onSurface);
    widgets::text(&desc, x + 58.0, cy + 24.0, 12.0, c.onSurfaceVariant);
    cy += 58.0;

    conflict_file_card(x + 22.0, cy, w - 44.0, &t("原文件"), &dst, &dst_size, &dst_time, dst.is_dir());
    cy += 96.0;
    conflict_file_card(x + 22.0, cy, w - 44.0, &t("替换为"), &src, &src_size, &src_time, src.is_dir());
    cy += 100.0;

    let name_st = state::conflict_name_for(&dst, &target_name);
    let focus = remember(|| mutableStateOf(0usize));
    let field = remember(|| InputFieldState::new(name_st, focus, 3));
    widgets::text(&t("名称"), x + 22.0, cy + 6.0, 12.0, c.onSurfaceVariant);
    Column(Modifier::new(), VerticalArrangement::Top, HorizontalAlignment::Start, |scope| {
        scope.Item(Modifier::new().height(cy), || {});
        scope.Item(Modifier::new().height(30.0), || {
            Row(Modifier::new().size(w - 22.0, 30.0), HorizontalArrangement::Start,
                VerticalAlignment::Top, |scope| {
                scope.Item(Modifier::new().width(60.0), || {});
                scope.Item(Modifier::new().width(w - 104.0), || {
                    InputField(Modifier::new().size(w - 104.0, 30.0),
                        field, t("名称").into(), t("名称").into(), false);
                });
            });
        });
    });

    let typed = name_st.get();
    let typed_file = Path::new(&typed)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let typed_target = dst.parent().map(|dir| dir.join(&typed_file));
    // 输入的名字在目标目录里还不存在时是重命名，否则按替换处理。
    let is_rename = !typed.trim().is_empty()
        && typed != target_name
        && typed_target.as_ref().is_none_or(|p| !p.exists());
    let policy = if is_rename {
        ConflictPolicy::CustomName(typed_file)
    } else {
        ConflictPolicy::Overwrite
    };
    let action_label = if is_rename { t("重命名") } else { t("替换") };

    let by = y + h - 54.0;
    widgets::button(x + 22.0, by, 88.0, 34.0, &t("全部替换"), false, true,
        || dispatch(Intent::ResolveConflict(ConflictPolicy::Overwrite)));
    widgets::button(x + 118.0, by, 88.0, 34.0, &t("全部跳过"), false, true,
        || dispatch(Intent::ResolveConflict(ConflictPolicy::Skip)));
    widgets::button(x + w - 300.0, by, 80.0, 34.0, &t("跳过"), false, true,
        || dispatch(Intent::ResolveConflict(ConflictPolicy::Skip)));
    widgets::button(x + w - 212.0, by, 80.0, 34.0, &t("取消"), false, true,
        || dispatch(Intent::CancelConflict));
    widgets::button(x + w - 124.0, by, 102.0, 34.0, &action_label, true, true, move || {
        dispatch(Intent::ResolveConflict(policy.clone()));
    });
    });
}

fn purge_card() {
    let Some(paths) = state::purge_request() else { return };
    let empty_all = paths.is_empty();
    let (_, _, w, h) = center_sized(CARD_W, 240.0);
    dim();
    let (x, y) = (0.0, 0.0);
    dialog_canvas(w, h, || {
    card(x, y, w, h, &crate::i18n::t(if empty_all { "清空回收站" } else { "永久删除" }));
    let c = currentColorScheme();
    if empty_all {
        widgets::text(&crate::i18n::t("确定要清空回收站吗？"),
            x + 24.0, y + 76.0, 14.0, c.onSurface);
        widgets::text(&crate::i18n::t("此操作不可撤销。"), x + 24.0, y + 108.0, 14.0, c.error);
    } else {
        widgets::text(&format!("{}：{}", crate::i18n::t("项目数"), paths.len()),
            x + 24.0, y + 76.0, 14.0, c.onSurfaceVariant);
        widgets::text(&crate::i18n::t("此操作不可撤销。"), x + 24.0, y + 108.0, 14.0, c.error);
    }
    widgets::button(x + w - 200.0, y + h - 54.0, 88.0, 34.0, &crate::i18n::t("取消"), false, true,
        || dispatch(Intent::AnswerPurge(false)));
    widgets::button(x + w - 104.0, y + h - 54.0, 84.0, 34.0,
        &crate::i18n::t(if empty_all { "清空" } else { "删除" }), true, true,
        || dispatch(Intent::AnswerPurge(true)));
    });
}

fn icon_button(x: f32, y: f32, size: f32, glyph: &str, action: impl Fn() + 'static) {
    let c = currentColorScheme();
    widgets::rrect(x, y, size, size, 6.0, c.surfaceContainerHigh);
    widgets::text_in(glyph, x, y, size, size, 18.0, c.onSurface);
    widgets::click(x, y, size, size, action);
}

fn progress_card() {
    let Some(p) = state::progress_state() else { return };
    let c = currentColorScheme();
    let t = crate::i18n::t;
    let (vw, vh) = state::viewport();
    let w = 480.0f32.min(vw - 32.0);
    let h = 168.0f32.min(vh - 32.0);
    dim();
    let (x, y) = (0.0, 0.0);
    dialog_canvas(w, h, || {
    widgets::rrect(x, y, w, h, 12.0, c.surfaceContainerLowest);

    let title = match p.kind {
        ClipKind::Copy => t("正在复制"),
        ClipKind::Cut => t("正在移动"),
    };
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
        format!("{} / {}", format::human_size(p.done, false), format::human_size(p.total, false))
    } else {
        format::human_size(p.done, false)
    };
    // started_ms=0 只出现在测试夹具里；真实传输一定有开始时刻。
    let elapsed = if p.started_ms > 0 {
        format::now_ms().saturating_sub(p.started_ms) as f64 / 1000.0
    } else {
        0.0
    };
    let valid_rate = p.done > 0 && elapsed >= 0.05;
    let speed = if valid_rate {
        format!("{}/s", format::human_size((p.done as f64 / elapsed) as u64, false))
    } else {
        String::new()
    };
    let eta = if valid_rate && p.total > p.done {
        let remain = ((p.total - p.done) as f64 / (p.done as f64 / elapsed)).ceil() as u64;
        format!("{} {}", t("剩余"), format::duration_text(remain))
    } else {
        String::new()
    };
    let status = if p.paused { t("已暂停") } else { format!("{} · {}", speed, eta) };
    let id = p.id;

    widgets::text(&title, x + 22.0, y + 18.0, 15.0, c.onSurface);
    widgets::text(&pct, x + w - 82.0, y + 18.0, 14.0, c.onSurfaceVariant);
    widgets::text(&p.current, x + 22.0, y + 46.0, 11.0, c.onSurfaceVariant);
    widgets::rrect(x + 22.0, y + 72.0, w - 44.0, 8.0, 4.0, c.outlineVariant);
    if frac > 0.0 {
        widgets::rrect(x + 22.0, y + 72.0, (w - 44.0) * frac, 8.0, 4.0, c.primary);
    }
    widgets::text(&amount, x + 22.0, y + 90.0, 11.0, c.onSurfaceVariant);
    widgets::text(&status, x + 22.0, y + 108.0, 11.0, c.onSurfaceVariant);

    let by = y + h - 48.0;
    icon_button(x + w - 142.0, by, 34.0, super::icons::STOP, move || {
        dispatch(Intent::CancelTransfer { id });
    });
    if p.paused {
        icon_button(x + w - 98.0, by, 34.0, super::icons::PLAY, move || {
            dispatch(Intent::ResumeTransfer { id });
        });
        widgets::text(&t("已暂停"), x + 22.0, y + 126.0, 11.0, c.onSurfaceVariant);
    } else {
        icon_button(x + w - 98.0, by, 34.0, super::icons::PAUSE, move || {
            dispatch(Intent::PauseTransfer { id });
        });
    }
    });
}

fn toast() {
    let Some(text) = state::toast_text() else { return };
    let (vw, vh) = state::viewport();
    let w = 360.0f32.min(vw - 32.0);
    // Toast 底部居中：LayoutBox 的 BottomCenter 对齐 + 底部留白 18，零 offset。
    let hint = 18.0f32;
    LayoutBox(Modifier::new().size(vw, vh - hint), Alignment::BottomCenter, |scope| {
        scope.Item(Modifier::new().size(w, 34.0), || {
            Snackbar(Modifier::new().size(w, 34.0), text, None);
        });
    });
}

pub fn draw_all() {
    // 优先级与 reducer 的 Esc 分层一致：先画外层，再画被它压住的内层。
    if state::props_snapshot().is_some() {
        props_card();
    } else if state::open_with_snapshot().is_some() {
        open_with_card();
    } else if state::hash_snapshot().is_some() {
        hash_card();
    } else if !state::conflict_entries().is_empty() {
        conflict_card();
    } else if state::purge_request().is_some() {
        purge_card();
    }
    progress_card();
    toast();
}
