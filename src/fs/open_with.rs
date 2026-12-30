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

/// 桌面应用启动描述：由 `.desktop` 的 `[Desktop Entry]` 解析而来。
#[derive(Debug, PartialEq, Eq)]
struct DesktopLaunch {
    args: Vec<String>,
    workdir: Option<PathBuf>,
    terminal: bool,
}

/// 展开 `.desktop` 的 `Exec` 模板为命令行：双击启动应用时没有文件参数，
/// 因此丢弃 `%f/%F/%u/%U/%i/%c/%k` 等字段码，`%%` 还原为字面 `%`。
fn desktop_exec_args(template: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in split_exec(template) {
        let mut s = String::new();
        let mut chars = token.chars();
        while let Some(c) = chars.next() {
            if c == '%' {
                match chars.next() {
                    Some('%') => s.push('%'),
                    Some(_) => {} // freedesktop 字段码，无文件上下文时丢弃
                    None => s.push('%'),
                }
            } else {
                s.push(c);
            }
        }
        if !s.is_empty() {
            out.push(s);
        }
    }
    out
}

/// 只读 `.desktop` 主段的 Exec / Path / Terminal，供双击启动应用。
fn parse_desktop_launch(path: &Path) -> Option<DesktopLaunch> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_main = false;
    let mut exec: Option<String> = None;
    let mut workdir: Option<String> = None;
    let mut terminal = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some(v) = line.strip_prefix("Exec=") {
            if exec.is_none() {
                exec = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("Path=") {
            if workdir.is_none() {
                workdir = Some(v.to_string());
            }
        } else if line == "Terminal=true" {
            terminal = true;
        }
    }
    let args = desktop_exec_args(exec?.as_str());
    if args.is_empty() {
        return None;
    }
    let workdir = workdir.map(|d| {
        let d = Path::new(&d);
        if d.is_absolute() {
            d.to_path_buf()
        } else {
            path.parent().unwrap_or_else(|| Path::new(".")).join(d)
        }
    });
    Some(DesktopLaunch { args, workdir, terminal })
}

/// 双击桌面应用时直接运行它，而不是交给 `xdg-open` / `explorer.exe` 当文档打开。
/// 返回 `None` 表示不是可运行的应用，调用方回退到系统默认打开。
///
/// - Linux：`.desktop` 解析 `[Desktop Entry]` 的 Exec/Path/Terminal；
///   `.AppImage` 与带执行权限的普通文件（二进制/脚本）直接执行，缺执行位时补上。
/// - Windows：`.exe/.com` 直接执行；`.lnk/.bat/.cmd` 交给 explorer 按定义
///   （含参数、工作目录）运行目标。
pub(crate) fn launch_desktop_app(path: &Path) -> Option<io::Result<()>> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    #[cfg(windows)]
    {
        match ext.as_str() {
            // 快捷方式与批处理由 Shell 按定义（含参数、工作目录）运行。
            "lnk" | "bat" | "cmd" => {
                return Some(Command::new("explorer.exe").arg(path).spawn().map(|_| ()));
            }
            "exe" | "com" => {
                return Some(Command::new(path).spawn().map(|_| ()));
            }
            _ => {}
        }
    }
    #[cfg(unix)]
    {
        if ext == "desktop" {
            return Some(launch_desktop_entry(path));
        }
        if ext == "appimage" {
            return Some(launch_executable(path));
        }
        use std::os::unix::fs::PermissionsExt;
        if let Ok(md) = std::fs::metadata(path) {
            if md.is_file() && md.permissions().mode() & 0o111 != 0 {
                return Some(launch_executable(path));
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    let _ = ext;
    None
}

#[cfg(unix)]
fn launch_desktop_entry(path: &Path) -> io::Result<()> {
    let launch = parse_desktop_launch(path).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "desktop 文件缺少可执行的 Exec")
    })?;
    let mut cmd = Command::new(&launch.args[0]);
    cmd.args(&launch.args[1..]);
    if let Some(dir) = &launch.workdir {
        cmd.current_dir(dir);
    }
    if launch.terminal {
        for term in ["x-terminal-emulator", "gnome-terminal", "konsole", "xfce4-terminal", "xterm"] {
            if which(term).is_some() {
                let mut tcmd = Command::new(term);
                tcmd.arg("-e").args(&launch.args);
                if let Some(dir) = &launch.workdir {
                    tcmd.current_dir(dir);
                }
                return tcmd.spawn().map(|_| ());
            }
        }
    }
    cmd.spawn().map(|_| ())
}

#[cfg(unix)]
fn launch_executable(path: &Path) -> io::Result<()> {
    match Command::new(path).spawn() {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            // 从其它文件系统拷来的 AppImage 可能丢了执行位，补上再试一次。
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(path)?.permissions();
            perms.set_mode(perms.mode() | 0o111);
            std::fs::set_permissions(path, perms)?;
            Command::new(path).spawn().map(|_| ())
        }
        Err(e) => Err(e),
    }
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
pub(crate) fn desktop_dirs() -> Vec<PathBuf> {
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
    fn desktop_exec_args_drops_field_codes_and_keeps_quotes() {
        assert_eq!(
            desktop_exec_args("flameshot gui %f --delay 100"),
            vec!["flameshot", "gui", "--delay", "100"],
        );
        assert_eq!(
            desktop_exec_args("\"/opt/My App/run\" --icon=%i %%literal %U"),
            vec!["/opt/My App/run", "--icon=", "%literal"],
        );
        assert!(desktop_exec_args("   ").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn parse_desktop_launch_reads_exec_path_and_terminal() {
        let dir = std::env::temp_dir().join(format!("filemgr-launch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app.desktop");
        std::fs::write(
            &file,
            "[Desktop Entry]\nName=App\nExec=/opt/app/bin/app --flag %u\nPath=sub\nTerminal=true\n\
             [Desktop Action other]\nExec=other --action\n",
        )
        .unwrap();
        let launch = parse_desktop_launch(&file).unwrap();
        assert_eq!(launch.args, vec!["/opt/app/bin/app", "--flag"]);
        assert_eq!(launch.workdir, Some(dir.join("sub")));
        assert!(launch.terminal);
        let _ = std::fs::remove_dir_all(&dir);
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
