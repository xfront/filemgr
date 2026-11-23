//! “打开方式”：候选程序发现、默认程序映射与按指定程序启动。
//!
//! 不引入额外依赖：Linux 读 freedesktop `.desktop`，macOS 列 `/Applications`，
//! Windows 在 PATH 与常见安装目录里找可执行文件。所有平台都保留「系统默认程序」。

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// 交给操作系统关联程序（等价于原来的 `open_in_os`）。
    System,
    /// freedesktop `.desktop` 的 Exec 模板（仅 Linux 候选会构造）。
    #[allow(dead_code)]
    Exec(String),
    /// Windows / PATH 上的可执行文件。
    Exe(PathBuf),
    /// macOS 的 `.app` 名字，用 `open -a` 启动。
    #[cfg(target_os = "macos")]
    MacApp(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWithApp {
    /// 写入配置的稳定标识（`system` / `desktop:<file>` / `exe:<path>` / `mac:<name>`）。
    pub id: String,
    pub label: String,
    pub launch: Launch,
    /// `.desktop` 声明的 MIME 类型，用于把相关程序排到列表前面。
    pub mimes: Vec<String>,
}

/// 平台候选只在首次打开“打开方式”时扫描一次；进程内安装应用变化很少。
static PLATFORM_CANDIDATES: OnceLock<Vec<OpenWithApp>> = OnceLock::new();

fn platform_candidates_cached() -> &'static [OpenWithApp] {
    PLATFORM_CANDIDATES.get_or_init(platform_candidates)
}

pub fn system_app() -> OpenWithApp {
    OpenWithApp {
        id: "system".into(),
        label: "系统默认程序".into(),
        launch: Launch::System,
        mimes: Vec::new(),
    }
}

/// 路径的扩展名（小写，不带点）；无扩展名时为空串。
pub fn extension(path: &Path) -> String {
    path.extension()
        .map(|s| s.to_string_lossy().trim().to_lowercase())
        .unwrap_or_default()
}

/// 一组文件的共同扩展名；空扩展名或不一致时返回 `None`。
pub fn common_extension(paths: &[PathBuf]) -> Option<String> {
    let mut ext: Option<String> = None;
    for p in paths {
        let e = extension(p);
        if e.is_empty() {
            return None;
        }
        match &ext {
            None => ext = Some(e),
            Some(first) if first == &e => {}
            Some(_) => return None,
        }
    }
    ext
}

/// 扩展名对应的 MIME 提示：用于把图片/文本/音视频相关程序排到前面。
fn mime_hints(ext: &str) -> Vec<String> {
    let hints: &[&str] = match ext {
        "txt" | "md" | "log" | "csv" | "json" | "toml" | "yaml" | "yml" | "ini" => {
            &["text/plain", "text/*"]
        }
        "rs" | "c" | "h" | "cpp" | "py" | "js" | "ts" | "jsx" | "tsx" | "sh" | "bat" => {
            &["text/plain", "text/x-*"]
        }
        "html" | "htm" | "xml" => &["text/html", "text/*"],
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "ico" => {
            &["image/png", "image/jpeg", "image/*"]
        }
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" => &["audio/*"],
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" => &["video/*"],
        "pdf" => &["application/pdf"],
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" => &["application/zip"],
        _ => &[],
    };
    hints.iter().map(|s| s.to_string()).collect()
}

fn mime_matches(app: &OpenWithApp, hints: &[String]) -> bool {
    hints.iter().any(|hint| {
        app.mimes.iter().any(|mime| {
            if let Some(prefix) = hint.strip_suffix('*') {
                mime.starts_with(prefix)
            } else {
                mime == hint
            }
        })
    })
}

/// 对话框候选列表：系统默认 → 已保存的默认 → 按相关性排序的全部平台程序。
pub fn candidates(paths: &[PathBuf]) -> Vec<OpenWithApp> {
    let ext = common_extension(paths).unwrap_or_default();
    let hints = mime_hints(&ext);
    let default_id = crate::state::default_open_with(&ext);

    let mut out = vec![system_app()];
    if let Some(id) = default_id.as_ref().and_then(|id| app_from_id(id)) {
        out.push(id);
    }

    let mut rest = platform_candidates_cached().to_vec();
    rest.sort_by(|a, b| {
        let ra = if mime_matches(a, &hints) { 0 } else { 1 };
        let rb = if mime_matches(b, &hints) { 0 } else { 1 };
        ra.cmp(&rb).then_with(|| a.label.cmp(&b.label))
    });
    for app in rest {
        if default_id.as_ref() == Some(&app.id) {
            continue;
        }
        if !out.iter().any(|a| a.id == app.id) {
            out.push(app);
        }
    }
    out
}

/// 从配置里的 id 还原应用；已失效的自定义项返回 `None`，调用方回退系统默认。
pub fn app_from_id(id: &str) -> Option<OpenWithApp> {
    if id == "system" {
        return Some(system_app());
    }
    if id.starts_with("desktop:") {
        if let Some(app) = platform_candidates_cached().iter().find(|a| a.id == id) {
            return Some(app.clone());
        }
        return desktop_dirs()
            .iter()
            .map(|d| d.join(id.trim_start_matches("desktop:")))
            .find(|p| p.is_file())
            .and_then(|p| parse_desktop(&p));
    }
    if let Some(s) = id.strip_prefix("exe:") {
        let p = PathBuf::from(s);
        if p.is_file() {
            return Some(path_app(&p));
        }
        return None;
    }
    if let Some(_name) = id.strip_prefix("mac:") {
        // 只在候选仍然存在时还原，避免卸载应用后留下永久失效的保存项。
        return platform_candidates_cached()
            .iter()
            .find(|a| a.id == id)
            .cloned();
    }
    None
}

/// 按指定程序打开一组文件。
pub fn open_with_app(paths: &[PathBuf], app: &OpenWithApp) -> io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    match &app.launch {
        Launch::System => {
            let mut last = None;
            for p in paths {
                if let Err(e) = crate::fs::places::open_in_os(p) {
                    last = Some(e);
                }
            }
            match last {
                Some(e) => Err(e),
                None => Ok(()),
            }
        }
        Launch::Exec(tpl) => {
            let args = exec_args(tpl, paths)?;
            Command::new(&args[0]).args(&args[1..]).spawn().map(|_| ())
        }
        Launch::Exe(exe) => Command::new(exe).args(paths).spawn().map(|_| ()),
        #[cfg(target_os = "macos")]
        Launch::MacApp(name) => Command::new("open")
            .arg("-a")
            .arg(name)
            .args(paths)
            .spawn()
            .map(|_| ()),
    }
}

/// 把 `.desktop` 的 Exec 模板展开成命令行参数：丢掉 `%f/%F/%u/%U`，再把目标路径附在末尾。
fn exec_args(template: &str, paths: &[PathBuf]) -> io::Result<Vec<String>> {
    let mut args = split_exec(template);
    if args.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "程序命令为空"));
    }
    args.retain(|a| !a.contains("%f") && !a.contains("%F") && !a.contains("%u") && !a.contains("%U"));
    args.extend(paths.iter().map(|p| p.to_string_lossy().into_owned()));
    Ok(args)
}

/// 支持单/双引号与反斜杠转义的轻量 Exec 分词器。
fn split_exec(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '\'' | '"' => {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                } else {
                    cur.push(ch);
                }
            }
            c if c.is_whitespace() && quote.is_none() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn path_app(path: &Path) -> OpenWithApp {
    let label = path
        .file_stem()
        .map(|s| s.to_string_lossy().replace('-', " "))
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    OpenWithApp {
        id: format!("exe:{}", path.to_string_lossy()),
        label,
        launch: Launch::Exe(path.to_path_buf()),
        mimes: Vec::new(),
    }
}

#[cfg(target_os = "macos")]
fn mac_app(name: &str) -> OpenWithApp {
    OpenWithApp {
        id: format!("mac:{name}"),
        label: name.to_string(),
        launch: Launch::MacApp(name.to_string()),
        mimes: Vec::new(),
    }
}

#[cfg(not(target_os = "macos"))]
fn which(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = candidate.with_extension("exe");
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

#[cfg(all(unix, not(target_os = "macos")))]
fn desktop_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(xdg).join("applications"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_DIRS") {
        for d in std::env::split_paths(&xdg) {
            dirs.push(d.join("applications"));
        }
    }
    dirs.push(PathBuf::from("/usr/share/applications"));
    dirs.push(PathBuf::from("/usr/local/share/applications"));
    dirs.sort();
    dirs.dedup();
    dirs
}

#[cfg(all(unix, not(target_os = "macos")))]
fn parse_desktop(path: &Path) -> Option<OpenWithApp> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_main = false;
    let mut name: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut mimes: Vec<String> = Vec::new();
    let mut skip = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main || line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(v) = line.strip_prefix("Name=") {
            if name.is_none() {
                name = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("Exec=") {
            if exec.is_none() {
                exec = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("MimeType=") {
            mimes = v
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        } else if let Some(v) = line.strip_prefix("TryExec=") {
            if let Some(cmd) = split_exec(v).into_iter().next() {
                if which(&cmd).is_none() {
                    skip = true;
                }
            }
        }
    }
    if skip {
        return None;
    }
    let exec = exec.filter(|s| !s.is_empty())?;
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let label = name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| file_name.trim_end_matches(".desktop").to_string());
    Some(OpenWithApp {
        id: format!("desktop:{file_name}"),
        label,
        launch: Launch::Exec(exec),
        mimes,
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_candidates() -> Vec<OpenWithApp> {
    let mut out: Vec<OpenWithApp> = Vec::new();
    for dir in desktop_dirs() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("desktop"))
            {
                continue;
            }
            if let Some(app) = parse_desktop(&path) {
                if !out.iter().any(|a| a.label == app.label) {
                    out.push(app);
                }
            }
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    for name in [
        "gedit",
        "gnome-text-editor",
        "kate",
        "mousepad",
        "code",
        "codium",
        "eog",
        "gimp",
        "vlc",
        "evince",
        "libreoffice",
        "firefox",
        "chromium",
        "google-chrome",
    ] {
        if let Some(p) = which(name) {
            let app = path_app(&p);
            if !out.iter().any(|a| a.label == app.label) {
                out.push(app);
            }
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn push_mac_app(out: &mut Vec<OpenWithApp>, path: &Path) {
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
    {
        return;
    }
    let Some(name) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
        return;
    };
    let app = mac_app(&name);
    if !out.iter().any(|a| a.id == app.id) {
        out.push(app);
    }
}

#[cfg(target_os = "macos")]
fn platform_candidates() -> Vec<OpenWithApp> {
    let mut dirs = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Library/CoreServices"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join("Applications"));
    }
    let mut out: Vec<OpenWithApp> = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            push_mac_app(&mut out, &path);
            // Utilities 等常见分组在下一层，扫一层即可覆盖大多数系统应用。
            if path.is_dir() {
                if let Ok(children) = std::fs::read_dir(path) {
                    for child in children.flatten() {
                        push_mac_app(&mut out, &child.path());
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

#[cfg(windows)]
fn platform_candidates() -> Vec<OpenWithApp> {
    let mut out: Vec<OpenWithApp> = Vec::new();
    for name in ["notepad.exe", "mspaint.exe", "explorer.exe"] {
        if let Some(p) = which(name) {
            out.push(path_app(&p));
        }
    }
    let mut roots = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(v) = std::env::var_os(var) {
            roots.push(PathBuf::from(v));
        }
    }
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        for entry in entries.flatten().filter(|e| e.path().is_dir()) {
            let dir = entry.path();
            for exe in ["Code.exe", "notepad++.exe", "chrome.exe", "msedge.exe", "firefox.exe"] {
                let p = dir.join(exe);
                if p.is_file() {
                    let app = path_app(&p);
                    if !out.iter().any(|a| a.id == app.id) {
                        out.push(app);
                    }
                }
            }
        }
    }
    out
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn desktop_dirs() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn parse_desktop(_path: &Path) -> Option<OpenWithApp> {
    None
}

#[cfg(not(any(windows, unix)))]
fn platform_candidates() -> Vec<OpenWithApp> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_extension_requires_same_non_empty_ext() {
        assert_eq!(
            common_extension(&[PathBuf::from("a.txt"), PathBuf::from("b.TXT")]),
            Some("txt".into())
        );
        assert_eq!(
            common_extension(&[PathBuf::from("a.txt"), PathBuf::from("b.md")]),
            None
        );
        assert_eq!(common_extension(&[PathBuf::from("README")]), None);
    }

    #[test]
    fn exec_args_replace_placeholders_and_append_paths() {
        let args = exec_args("gedit %f --wait", &[PathBuf::from("/tmp/a b.txt")]).unwrap();
        assert_eq!(args, vec!["gedit", "--wait", "/tmp/a b.txt"]);
        let args = exec_args(
            "\"C:\\\\Program Files\\\\App\\\\app.exe\" %F",
            &[PathBuf::from("a.txt"), PathBuf::from("b.txt")],
        )
        .unwrap();
        assert_eq!(args.len(), 3);
        assert_eq!(args[1], "a.txt");
        assert_eq!(args[2], "b.txt");
    }

    #[test]
    fn mime_relevance_matches_related_apps() {
        let hints = mime_hints("png");
        let image_viewer = OpenWithApp {
            id: "desktop:eog.desktop".into(),
            label: "Image Viewer".into(),
            launch: Launch::Exec("eog %f".into()),
            mimes: vec!["image/png".into()],
        };
        let terminal = OpenWithApp {
            id: "desktop:terminal.desktop".into(),
            label: "Terminal".into(),
            launch: Launch::Exec("gnome-terminal".into()),
            mimes: Vec::new(),
        };
        assert!(mime_matches(&image_viewer, &hints));
        assert!(!mime_matches(&terminal, &hints));
    }
}
