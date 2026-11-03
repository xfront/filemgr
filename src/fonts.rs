//! 应用本地字体注入。
//!
//! compose-rs 的默认字体集合按「类别 + 打分」挑一个 CJK 文件，Windows 上
//! `SimsunExtG.ttf`（生僻字扩展字体，几乎没有常用汉字字形）会以 CJK 身份排在
//! 微软雅黑之前，于是正文全是豆腐块。这里按显式优先级重新装配集合，覆盖宿主
//! 在 `resumed()` 里装的默认值，不改共享库。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

static DONE: AtomicBool = AtomicBool::new(false);

/// `(文件名, 家族别名)`：顺序即 fallback 链顺序 —— 拉丁在前，汉字缺字后才回落 CJK。
const CANDIDATES: &[(&str, &str)] = &[
    ("segoeui.ttf", "sans-serif"),
    ("msyh.ttc", "sans-serif"),
    ("msyh.ttf", "sans-serif"),
    ("NotoSansSC-Regular.otf", "sans-serif"),
    ("simhei.ttf", ""),
    ("simsun.ttc", ""),
    ("consola.ttf", "monospace"),
    ("CascadiaCode.ttf", "monospace"),
];

/// 幂等：`App::content()` 每次重组都会调用，只有第一次真正装配。
pub fn install_text_context() {
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let mut fc = valo::FontCollection::default();
    let mut loaded = 0usize;
    for (name, alias) in CANDIDATES {
        let Some(path) = find(name) else { continue };
        let Ok(bytes) = std::fs::read(&path) else { continue };
        // from_bytes 只解析 face 0；TTC 的其余字面不进内存，避免常驻几十 MB。
        let Some(mut font) = valo::Font::from_bytes(bytes) else { continue };
        if !alias.is_empty() {
            font.add_alias(alias);
        }
        let id = fc.add(font);
        fc.add_fallback(id);
        loaded += 1;
    }
    if loaded > 0 {
        compose::render::init_text_context(fc);
    }
    eprintln!("[filemgr] fonts loaded: {loaded}");
}

fn find(name: &str) -> Option<PathBuf> {
    font_dirs()
        .into_iter()
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(w) = std::env::var_os("WINDIR") {
        dirs.push(Path::new(&w).join("Fonts"));
    }
    dirs.push(PathBuf::from("C:/Windows/Fonts"));
    dirs.push(PathBuf::from("/usr/share/fonts"));
    dirs.push(PathBuf::from("/System/Library/Fonts"));
    dirs
}
