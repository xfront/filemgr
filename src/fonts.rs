//! 应用本地字体注入。
//!
//! compose-rs 的默认字体集合按「类别 + 打分」挑一个 CJK 文件，Windows 上
//! `SimsunExtG.ttf`（生僻字扩展字体，几乎没有常用汉字字形）会以 CJK 身份排在
//! 微软雅黑之前，于是正文全是豆腐块。这里按显式优先级重新装配集合，覆盖宿主
//! 在 `resumed()` 里装的默认值，不改共享库。
//!
//! 名单同时覆盖三个桌面平台的常见字体：Windows 的字体目录是平铺的，Linux/macOS
//! 的在子目录里，所以查文件时先直接拼路径、拼不中再走一次递归索引。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

static DONE: AtomicBool = AtomicBool::new(false);

/// `(文件名, 家族别名, 是否含汉字)`：顺序即 fallback 链顺序 —— 拉丁在前，汉字缺字后才回落 CJK。
const CANDIDATES: &[(&str, &str, bool)] = &[
    // Windows
    ("segoeui.ttf", "sans-serif", false),
    ("msyh.ttc", "sans-serif", true),
    ("msyh.ttf", "sans-serif", true),
    ("simhei.ttf", "", true),
    ("simsun.ttc", "", true),
    ("consola.ttf", "monospace", false),
    ("CascadiaCode.ttf", "monospace", false),
    // macOS
    ("Helvetica.ttc", "sans-serif", false),
    ("PingFang.ttc", "sans-serif", true),
    ("Hiragino Sans GB.ttc", "", true),
    ("Songti.ttc", "", true),
    ("Menlo.ttc", "monospace", false),
    // Linux（freedesktop 发行包，各家命名不同，命中谁就用谁）
    ("DejaVuSans.ttf", "sans-serif", false),
    ("LiberationSans-Regular.ttf", "sans-serif", false),
    ("Ubuntu-R.ttf", "sans-serif", false),
    ("NotoSansCJK-Regular.ttc", "sans-serif", true),
    ("NotoSansCJKsc-Regular.otf", "sans-serif", true),
    ("NotoSansSC-Regular.otf", "sans-serif", true),
    ("SourceHanSansSC-Regular.otf", "sans-serif", true),
    ("wqy-microhei.ttc", "", true),
    ("wqy-zenhei.ttc", "", true),
    ("DroidSansFallbackFull.ttf", "", true),
    ("DejaVuSansMono.ttf", "monospace", false),
    ("LiberationMono-Regular.ttf", "monospace", false),
];

/// 幂等：`App::content()` 每次重组都会调用，只有第一次真正装配。
pub fn install_text_context() {
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let mut fc = valo::FontCollection::default();
    let mut loaded = 0usize;
    let mut has_cjk = false;
    for (name, alias, cjk) in CANDIDATES {
        let Some(path) = find(name) else { continue };
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        // from_bytes 只解析 face 0；TTC 的其余字面不进内存，避免常驻几十 MB。
        let Some(mut font) = valo::Font::from_bytes(bytes) else {
            continue;
        };
        if !alias.is_empty() {
            font.add_alias(alias);
        }
        let id = fc.add(font);
        fc.add_fallback(id);
        loaded += 1;
        has_cjk |= cjk;
    }
    // 名单没抓到汉字字体时让宿主默认值继续管事：框架的分类扫描覆盖面比这张名单广，
    // 换成一个「只有拉丁」的集合反而会把豆腐块带回来。Windows 是例外——那里必须
    // 抢在 SimsunExtG 前面，见模块开头。
    #[cfg(not(windows))]
    if !has_cjk {
        eprintln!("[filemgr] 名单里没有汉字字体，沿用框架默认字体集合");
        return;
    }
    if loaded > 0 {
        compose::render::init_text_context(fc);
    }
    eprintln!("[filemgr] fonts loaded: {loaded} (cjk={has_cjk})");
}

fn find(name: &str) -> Option<PathBuf> {
    let direct = font_dirs()
        .into_iter()
        .map(|d| d.join(name))
        .find(|p| p.is_file());
    if direct.is_some() {
        return direct;
    }
    // 平铺目录没命中：字体藏在子目录里（Linux 的 opentype/truetype、macOS 的 Supplemental），
    // 递归扫一次并缓存成「小写文件名 → 路径」索引，后面每个候选都白拿。
    let index = FONT_INDEX.get_or_init(build_index);
    index.get(&name.to_lowercase()).cloned()
}

static FONT_INDEX: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();

/// 递归扫字体目录，同名文件先到先得（`CANDIDATES` 的顺序即优先级）。
fn build_index() -> HashMap<String, PathBuf> {
    let mut map = HashMap::new();
    for dir in font_dirs() {
        walk(&dir, 4, &mut map);
    }
    map
}

fn walk(dir: &Path, depth: usize, map: &mut HashMap<String, PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for de in rd.flatten() {
        let path = de.path();
        if path.is_dir() {
            walk(&path, depth - 1, map);
        } else if let Some(file) = path.file_name().and_then(|s| s.to_str()) {
            map.entry(file.to_lowercase()).or_insert(path);
        }
    }
}

fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        if let Some(w) = std::env::var_os("WINDIR") {
            dirs.push(Path::new(&w).join("Fonts"));
        }
        dirs.push(PathBuf::from("C:\\Windows\\Fonts"));
        if let Some(home) = std::env::var_os("USERPROFILE") {
            dirs.push(Path::new(&home).join("AppData/Local/Microsoft/Windows/Fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        for root in [
            "/System/Library/Fonts",
            "/System/Library/Fonts/Supplemental",
            "/Library/Fonts",
        ] {
            dirs.push(PathBuf::from(root));
        }
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(Path::new(&home).join("Library/Fonts"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for root in [
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/usr/share/X11/fonts",
        ] {
            dirs.push(PathBuf::from(root));
        }
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(Path::new(&home).join(".local/share/fonts"));
            dirs.push(Path::new(&home).join(".fonts"));
        }
        if let Some(xdg) = std::env::var_os("XDG_DATA_DIRS") {
            for entry in std::env::split_paths(&xdg) {
                dirs.push(entry.join("fonts"));
            }
        }
    }
    dirs
}
