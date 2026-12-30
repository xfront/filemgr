//! 位置模型：驱动器、已知文件夹、快速访问、面包屑与地址解析。

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::entry::{FsEntry, Glyph};

/// 卷枚举结果带 TTL 缓存：Windows 上 `GetVolumeInformationW` / `GetDiskFreeSpaceExW`
/// 对映射网络盘、空光驱可能等待数秒，而侧栏每次重组都会枚举一遍。缓存后连续
/// 重组不再重复触发这些同步系统调用（首帧的开销靠跳过慢介质解决）。
static VOLUME_CACHE: LazyLock<Mutex<Option<(Instant, Vec<Volume>)>>> =
    LazyLock::new(|| Mutex::new(None));
const VOLUME_TTL: Duration = Duration::from_secs(30);

/// 一个卷（盘符 / 挂载点）的容量信息。
#[derive(Clone, Debug)]
pub struct Volume {
    pub root: PathBuf,
    pub letter: Option<char>,
    pub label: String,
    pub fs_name: String,
    pub total: u64,
    pub kind: VolumeKind,
}

/// 卷的介质类型。只有 Windows 能问出这些区分（GetDriveTypeW）；POSIX 上列不出介质，
/// 所以那边只会用到 Fixed / Removable，其余变体留着给侧栏图标和文案分档。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Other,
}

impl VolumeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixed => "本地磁盘",
            Self::Removable => "可移动磁盘",
            Self::Network => "网络位置",
            Self::Optical => "CD 驱动器",
            Self::RamDisk => "RAM 磁盘",
            Self::Other => "文件夹",
        }
    }

    pub fn glyph(self) -> Glyph {
        match self {
            Self::Removable => Glyph::Drive,
            Self::Network => Glyph::Network,
            Self::Optical => Glyph::Disk,
            _ => Glyph::Drive,
        }
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// 枚举所有卷（TTL 缓存）。锁的守卫只在取缓存 / 写缓存的语句内存活，
/// 真正的枚举在锁外做，避免后台线程等待时把 UI 线程卡住。
pub fn volumes() -> Vec<Volume> {
    if let Ok(guard) = VOLUME_CACHE.lock() {
        if let Some((at, cached)) = guard.as_ref() {
            if at.elapsed() < VOLUME_TTL {
                return cached.clone();
            }
        }
    }
    let fresh = volumes_uncached();
    if let Ok(mut guard) = VOLUME_CACHE.lock() {
        *guard = Some((Instant::now(), fresh.clone()));
    }
    fresh
}

/// 真正枚举卷：Windows 走 GetLogicalDrives，其它平台返回根目录。
fn volumes_uncached() -> Vec<Volume> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
        };
        const DRIVE_REMOVABLE: u32 = 2;
        const DRIVE_FIXED: u32 = 3;
        const DRIVE_REMOTE: u32 = 4;
        const DRIVE_CDROM: u32 = 5;
        const DRIVE_RAMDISK: u32 = 6;
        let mask = unsafe { GetLogicalDrives() };
        let mut out = Vec::new();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let wroot = wide(&root);
            let kind = match unsafe { GetDriveTypeW(wroot.as_ptr()) } {
                DRIVE_FIXED => VolumeKind::Fixed,
                DRIVE_REMOVABLE => VolumeKind::Removable,
                DRIVE_REMOTE => VolumeKind::Network,
                DRIVE_CDROM => VolumeKind::Optical,
                DRIVE_RAMDISK => VolumeKind::RamDisk,
                _ => VolumeKind::Other,
            };
            // 网络盘 / 光驱 / 可移动盘的这两个调用会等设备响应：映射网络盘掉线、
            // 空读卡器、空光驱各自都能卡上数秒。侧栏首帧同步枚举，这些介质只显示
            // 介质类型和盘符，不查标签与容量（total=0），把启动的白屏时间让出来。
            let mut label = String::new();
            let mut fs_name = String::new();
            let mut total = 0u64;
            if matches!(kind, VolumeKind::Fixed | VolumeKind::RamDisk) {
                let mut label_buf = [0u16; 128];
                let mut fs_buf = [0u16; 32];
                let mut serial = 0u32;
                let mut flags = 0u32;
                if unsafe {
                    GetVolumeInformationW(
                        wroot.as_ptr(),
                        label_buf.as_mut_ptr(),
                        label_buf.len() as u32,
                        &mut serial,
                        &mut flags,
                        &mut flags,
                        fs_buf.as_mut_ptr(),
                        fs_buf.len() as u32,
                    )
                } != 0
                {
                    label = from_wide(&label_buf);
                    fs_name = from_wide(&fs_buf);
                }
                let (mut _free, mut fixed_total) = (0u64, 0u64);
                let mut avail = 0u64;
                unsafe {
                    GetDiskFreeSpaceExW(wroot.as_ptr(), &mut avail, &mut fixed_total, &mut _free)
                };
                total = fixed_total;
            }
            out.push(Volume {
                root: PathBuf::from(root),
                letter: Some(letter),
                label,
                fs_name,
                total,
                kind,
            });
        }
        out
    }
    #[cfg(not(windows))]
    {
        // POSIX 没有盘符：根挂载点之外，把各平台的自动挂载目录列出来。
        // macOS 用 /Volumes，Linux 桌面用 /media 或 /run/media，服务器习惯 /mnt。
        let mut roots = vec![PathBuf::from("/")];
        let mut push_children = |dir: &str, two_levels: bool| {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for de in entries.flatten() {
                let p = de.path();
                if !p.is_dir() {
                    continue;
                }
                if two_levels && p.parent().and_then(|v| v.file_name()).and_then(|n| n.to_str())
                    == Some("media")
                {
                    // /run/media/<user>/<label>：跳过用户层，列出真正的挂载卷。
                    if let Ok(inner) = std::fs::read_dir(&p) {
                        for child in inner.flatten() {
                            let vol = child.path();
                            if vol.is_dir() {
                                roots.push(vol);
                            }
                        }
                    }
                } else {
                    roots.push(p);
                }
            }
        };
        push_children("/Volumes", false);
        push_children("/media", false);
        push_children("/run/media", true);
        push_children("/mnt", false);
        roots
            .into_iter()
            .map(|root| {
                let is_root = root == Path::new("/");
                let label = if is_root {
                    "/".to_string()
                } else {
                    root.file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default()
                };
                let (_free, total) = space_of(&root).unwrap_or((0, 0));
                Volume {
                    root,
                    letter: None,
                    label,
                    fs_name: String::new(),
                    total,
                    kind: if is_root {
                        VolumeKind::Fixed
                    } else {
                        VolumeKind::Removable
                    },
                }
            })
            .collect()
    }
}

/// 「此电脑」页里每个卷显示成 `本地磁盘 (C:)` 这样的名字。
pub fn volume_display_name(v: &Volume) -> String {
    match (v.letter, v.label.is_empty()) {
        (Some(l), true) => format!("{} ({l}:)", v.kind.label()),
        (Some(l), false) => format!("{} ({}:)", v.label, l),
        (None, _) => v.label.clone(),
    }
}

pub fn volume_entries() -> Vec<FsEntry> {
    volumes()
        .into_iter()
        .map(|v| {
            let name = volume_display_name(&v);
            // POSIX 上拿不到文件系统名（要读 /proc/mounts 或调 CoreServices），留空就别拼尾巴。
            let text = if v.fs_name.is_empty() {
                v.kind.label().to_string()
            } else {
                format!("{}, {}", v.kind.label(), v.fs_name)
            };
            let mut e = FsEntry::virtual_dir(&name, v.root.clone(), &text);
            e.size = v.total;
            e
        })
        .collect()
}

/// 侧栏树用：`path` 下的直接子目录（跳过隐藏项，按名排序）。
///
/// 同步只读一层，仅在节点展开时调用，成本与展开的节点数成正比。
/// `is_dir` 会跟随符号链接，所以指向目录的链接也能继续往下钻。
pub fn child_dirs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(path) else {
        return out;
    };
    for de in rd.flatten() {
        let p = de.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name) = p.file_name() else { continue };
        let name = name.to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        out.push((name, p));
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KnownFolder {
    Desktop,
    Downloads,
    Documents,
    Pictures,
    Music,
    Videos,
    Home,
    Profile,
}

impl KnownFolder {
    pub fn label(self) -> &'static str {
        match self {
            Self::Desktop => "桌面",
            Self::Downloads => "下载",
            Self::Documents => "文档",
            Self::Pictures => "图片",
            Self::Music => "音乐",
            Self::Videos => "视频",
            Self::Home => "主页",
            Self::Profile => "用户",
        }
    }

    pub fn glyph(self) -> Glyph {
        match self {
            Self::Desktop => Glyph::Desktop,
            Self::Downloads => Glyph::Download,
            Self::Documents => Glyph::Document,
            Self::Pictures => Glyph::Picture,
            Self::Music => Glyph::Music,
            Self::Videos => Glyph::Video,
            Self::Home => Glyph::Home,
            Self::Profile => Glyph::Folder,
        }
    }
}

pub fn known_folder_path(kf: KnownFolder) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
            FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Videos, SHGetKnownFolderPath,
        };
        let guid = match kf {
            KnownFolder::Desktop => &FOLDERID_Desktop,
            KnownFolder::Downloads => &FOLDERID_Downloads,
            KnownFolder::Documents => &FOLDERID_Documents,
            KnownFolder::Pictures => &FOLDERID_Pictures,
            KnownFolder::Music => &FOLDERID_Music,
            KnownFolder::Videos => &FOLDERID_Videos,
            KnownFolder::Profile | KnownFolder::Home => &FOLDERID_Profile,
        };
        let mut raw: *mut u16 = std::ptr::null_mut();
        let ok = unsafe { SHGetKnownFolderPath(guid, 0, std::ptr::null_mut(), &mut raw) };
        if ok == 0 && !raw.is_null() {
            let mut len = 0usize;
            while unsafe { *raw.add(len) } != 0 {
                len += 1;
            }
            let slice = unsafe { std::slice::from_raw_parts(raw, len) };
            let text = String::from_utf16_lossy(slice);
            use windows_sys::Win32::System::Com::CoTaskMemFree;
            unsafe { CoTaskMemFree(raw as *mut core::ffi::c_void) };
            let path = PathBuf::from(text);
            if path.exists() {
                return Some(path);
            }
        }
    }
    // 非 Windows（或 API 失败）：先问 XDG（Linux 桌面的目录名可以是本地化的，如 ~/桌面），
    // 再回落到 $HOME 下的英文名。macOS 没有 user-dirs.dirs，直接走后者。
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    if kf == KnownFolder::Profile || kf == KnownFolder::Home {
        return Some(home);
    }
    if let Some(p) = xdg_user_dir(kf, &home) {
        return Some(p);
    }
    let sub = match kf {
        KnownFolder::Desktop => "Desktop",
        KnownFolder::Downloads => "Downloads",
        KnownFolder::Documents => "Documents",
        KnownFolder::Pictures => "Pictures",
        KnownFolder::Music => "Music",
        KnownFolder::Videos => "Videos",
        KnownFolder::Profile | KnownFolder::Home => return Some(home),
    };
    let p = home.join(sub);
    if p.is_dir() { Some(p) } else { Some(home) }
}

/// `~/.config/user-dirs.dirs` 里的 `XDG_*_DIR`，值里的 `$HOME` 会展开。
#[cfg(windows)]
fn xdg_user_dir(_kf: KnownFolder, _home: &Path) -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
fn xdg_user_dir(kf: KnownFolder, home: &Path) -> Option<PathBuf> {
    let want = match kf {
        KnownFolder::Desktop => "XDG_DESKTOP_DIR",
        KnownFolder::Downloads => "XDG_DOWNLOAD_DIR",
        KnownFolder::Documents => "XDG_DOCUMENTS_DIR",
        KnownFolder::Pictures => "XDG_PICTURES_DIR",
        KnownFolder::Music => "XDG_MUSIC_DIR",
        KnownFolder::Videos => "XDG_VIDEOS_DIR",
        KnownFolder::Profile | KnownFolder::Home => return None,
    };
    let file = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(home.join(".config")))
        .map(|d| d.join("user-dirs.dirs"))?;
    let text = std::fs::read_to_string(file).ok()?;
    for line in text.lines() {
        let Some((key, rhs)) = line.trim().split_once('=') else {
            continue;
        };
        if key != want {
            continue;
        }
        let val = rhs
            .trim()
            .trim_matches('"')
            .replace("$HOME", &home.to_string_lossy());
        let p = PathBuf::from(val);
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

/// 侧栏「快速访问」的固定项。
pub fn quick_access() -> Vec<(KnownFolder, PathBuf)> {
    [
        KnownFolder::Desktop,
        KnownFolder::Downloads,
        KnownFolder::Documents,
        KnownFolder::Pictures,
        KnownFolder::Music,
        KnownFolder::Videos,
    ]
    .into_iter()
    .filter_map(|k| known_folder_path(k).map(|p| (k, p)))
    .collect()
}

/// 「回收站」虚拟页：显示应用内回收站里的条目。
pub const TRASH_VIRTUAL: &str = "filemgr:trash";

/// 回收站页的条目：路径指向回收站内部，但显示名/图标沿用删除前的文件。
pub fn trash_entries() -> Vec<FsEntry> {
    super::ops::trash_records()
        .into_iter()
        .filter_map(|r| {
            let path = r.path();
            let md = std::fs::metadata(&path).ok();
            md.as_ref()?;
            let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let size = md
                .as_ref()
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .unwrap_or(0);
            let mtime_ms = md
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(r.deleted_ms);
            let ext = Path::new(&r.name)
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let owner = md
                .as_ref()
                .map(|m| super::entry::owner_of(&path, m))
                .unwrap_or_default();
            Some(FsEntry {
                name: r.name,
                display_name: None,
                path,
                is_dir,
                is_link: false,
                hidden: false,
                size,
                mtime_ms,
                created_ms: 0,
                owner,
                permissions: md
                    .as_ref()
                    .map(super::entry::permissions_of)
                    .unwrap_or_default(),
                ext,
                virtual_item: false,
                virtual_type: None,
                size_known: !is_dir,
                glyph: None,
            })
        })
        .collect()
}

pub const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";

/// 旧版本主页的虚拟路径，只用于兼容旧地址输入；主页本身现在是真实个人目录。
pub const HOME_VIRTUAL: &str = "filemgr:home";

/// 主页标签的真实路径；拿不到时回退到旧虚拟路径，避免界面直接失效。
pub fn home_path() -> PathBuf {
    known_folder_path(KnownFolder::Home)
        .or_else(|| known_folder_path(KnownFolder::Profile))
        .unwrap_or_else(|| PathBuf::from(HOME_VIRTUAL))
}

pub fn is_virtual(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("filemgr:") || s.starts_with("::")
}

/// 地址栏输入框里显示的路径文本。
///
/// 主页现在本身就是真实目录；旧的 `filemgr:home` 输入仍换算成真实 home。
pub fn address_text(path: &Path) -> String {
    if path.to_string_lossy() == HOME_VIRTUAL {
        return home_path().to_string_lossy().into_owned();
    }
    path.to_string_lossy().into_owned()
}

/// 路径所属卷的标签：`C:\x` → `C:`；UNC → 共享名；取不到时空串。
pub fn volume_tag(path: &Path) -> String {
    match path.components().next() {
        Some(std::path::Component::Prefix(p)) => match p.kind() {
            // 盘符在 std 里是 u8，直接 Display 会打出 ASCII 码。
            std::path::Prefix::Disk(c) | std::path::Prefix::VerbatimDisk(c) => {
                format!("{}:", c.to_ascii_uppercase() as char)
            }
            _ => p.as_os_str().to_string_lossy().into_owned(),
        },
        _ => String::new(),
    }
}

/// 面包屑：`C:\a\b` → `[("C:", "C:\"), ("a", "C:\a"), ("b", "C:\a\b")]`。
pub fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let text = path.to_string_lossy();
    if text == HOME_VIRTUAL {
        return vec![("主页".to_string(), home_path())];
    }
    if text == TRASH_VIRTUAL {
        return vec![("回收站".to_string(), PathBuf::from(TRASH_VIRTUAL))];
    }
    if text == THIS_PC || text.starts_with("::{") {
        return vec![("此电脑".to_string(), PathBuf::from(THIS_PC))];
    }
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    let mut acc = PathBuf::new();
    for (i, comp) in path.components().enumerate() {
        let name = match comp {
            std::path::Component::Prefix(p) => {
                acc = PathBuf::from(p.as_os_str());
                out.push((volume_tag(path), acc.clone()));
                continue;
            }
            std::path::Component::RootDir => {
                acc.push(std::path::MAIN_SEPARATOR_STR);
                if out.is_empty() {
                    out.push((std::path::MAIN_SEPARATOR_STR.to_string(), PathBuf::from(&acc)));
                }
                continue;
            }
            std::path::Component::CurDir => continue,
            std::path::Component::ParentDir => {
                acc.pop();
                acc.pop();
                if out.len() > 1 {
                    out.pop();
                }
                continue;
            }
            std::path::Component::Normal(os) => os.to_string_lossy().into_owned(),
        };
        if i == 0 && acc.as_os_str().is_empty() {
            acc = PathBuf::from(&name);
        } else {
            acc.push(&name);
        }
        out.push((name, acc.clone()));
    }
    if out.is_empty() {
        out.push(("/".to_string(), PathBuf::from("/")));
    }
    out
}

/// 地址栏文本 → 路径。支持 `%VAR%`、`~`、`shell:` 与已知文件夹别名。
pub fn parse_address(raw: &str) -> Option<PathBuf> {
    let text = expand_tilde(&expand_vars(raw.trim().trim_matches('"')));
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    if lower == "shell:home" || lower == "主页" {
        return Some(home_path());
    }
    if lower == "shell:thispc" || lower == "此电脑" || lower == "shell:mycomputer" {
        return Some(PathBuf::from(THIS_PC));
    }
    if lower == "shell:trash" || lower == "回收站" {
        return Some(PathBuf::from(TRASH_VIRTUAL));
    }
    let known = [
        ("desktop", KnownFolder::Desktop),
        ("downloads", KnownFolder::Downloads),
        ("documents", KnownFolder::Documents),
        ("pictures", KnownFolder::Pictures),
        ("music", KnownFolder::Music),
        ("videos", KnownFolder::Videos),
    ];
    if let Some(rest) = lower.strip_prefix("shell:") {
        if let Some((_, k)) = known.iter().find(|(n, _)| *n == rest) {
            return known_folder_path(*k);
        }
    }
    if text == "~" {
        return known_folder_path(KnownFolder::Profile);
    }
    let p = PathBuf::from(&text);
    if p.is_absolute() {
        return Some(p);
    }
    // 相对路径按当前工作目录解析（与 `cd` 的直觉一致）。
    Some(std::env::current_dir().unwrap_or_default().join(p))
}

/// 展开开头的 `~` / `~/` / `~\\`，跨平台使用系统个人目录。
fn expand_tilde(input: &str) -> String {
    if !input.starts_with('~') {
        return input.to_string();
    }
    let home = known_folder_path(KnownFolder::Profile)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
        })
        .unwrap_or_default();
    let home = home.to_string_lossy().trim_end_matches(['/', '\\']).to_string();
    if home.is_empty() {
        return input.to_string();
    }
    let rest = &input[1..];
    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\') {
        let rest = rest.trim_start_matches(['/', '\\']);
        if rest.is_empty() {
            home
        } else {
            format!("{}{}{}", home, std::path::MAIN_SEPARATOR, rest)
        }
    } else {
        input.to_string()
    }
}

fn expand_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        // POSIX 风格 `$HOME` / `${HOME}`；Windows 的 `%VAR%` 在下面处理。
        if bytes[i] == b'$' {
            let (name, end) = if bytes.get(i + 1) == Some(&b'{') {
                match input[i + 2..].find('}') {
                    Some(off) => (&input[i + 2..i + 2 + off], i + 3 + off),
                    None => ("", i + 1),
                }
            } else {
                let mut end = i + 1;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                (&input[i + 1..end], end)
            };
            if !name.is_empty() {
                if let Some(v) = std::env::var_os(name) {
                    out.push_str(&v.to_string_lossy());
                    i = end;
                    continue;
                }
            }
        }
        if bytes[i] == b'%' {
            if let Some(end) = input[i + 1..].find('%') {
                let name = &input[i + 1..i + 1 + end];
                if !name.is_empty() {
                    if let Some(v) = std::env::var_os(name) {
                        out.push_str(&v.to_string_lossy());
                        i += end + 2;
                        continue;
                    }
                }
            }
        }
        let start = i;
        while i < bytes.len() && bytes[i] != b'%' {
            i += 1;
        }
        out.push_str(&input[start..i]);
    }
    out
}

/// 比较两个路径是否指向同一位置（Windows 忽略大小写与结尾斜杠）。
pub fn same_path(a: &Path, b: &Path) -> bool {
    if norm_key(a) == norm_key(b) {
        return true;
    }
    // macOS 既可能大小写不敏感，也可能格式化成大小写敏感卷；不能无条件小写。
    // 字符串不等时用 canonicalize 让文件系统给出真实答案。
    #[cfg(target_os = "macos")]
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return x == y;
    }
    false
}

pub fn norm_key(p: &Path) -> String {
    let mut s = p
        .to_string_lossy()
        .replace('/', std::path::MAIN_SEPARATOR_STR);
    while s.ends_with(std::path::MAIN_SEPARATOR_STR) && s.len() > 3 {
        s.pop();
    }
    #[cfg(windows)]
    {
        if let Some(stripped) = s.strip_prefix("\\\\?\\") {
            s = stripped.to_string();
        }
        s = s.to_lowercase();
    }
    // macOS 的大小写折叠放在 same_path 里用 canonicalize 判断，不能在这里无条件做。
    s
}

/// 上一级目录（到盘符根时返回 None，与资源管理器的向上按钮一致）。
pub fn parent_dir(p: &Path) -> Option<PathBuf> {
    if is_virtual(p) {
        return Some(home_path());
    }
    let parent = p.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    Some(parent.to_path_buf())
}

/// 该路径所属卷的空闲/总容量（用于状态栏）。
pub fn space_of(path: &Path) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let dir = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().unwrap_or(Path::new(".")).to_path_buf()
        };
        let w = wide(&dir.to_string_lossy());
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) } != 0 {
            return Some((avail, total));
        }
        return None;
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        let Ok(c) = CString::new(path.as_os_str().as_bytes()) else {
            return None;
        };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        // 空闲按 f_bavail（非 root 可用）算，和「属性」对话框里用户看到的一致。
        let bs = st.f_frsize.max(1) as u64;
        Some((bs * st.f_bavail as u64, bs * st.f_blocks as u64))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        None
    }
}

/// 打开文件/目录：桌面应用（`.desktop` / `.AppImage` / `.lnk` / 可执行文件）直接运行，
/// 其余交给系统默认程序。compose-rs 没有 shell 集成，这里直接调用平台命令。
pub fn open_in_os(path: &Path) -> std::io::Result<()> {
    if let Some(result) = super::open_with::launch_desktop_app(path) {
        return result;
    }
    #[cfg(windows)]
    {
        let p = path.to_string_lossy().into_owned();
        std::process::Command::new("explorer.exe")
            .arg(p)
            .spawn()
            .map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
    }
}

/// 在系统文件管理器里选中该文件（`explorer /select,`）。
pub fn reveal_in_os(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let p = path.to_string_lossy().into_owned();
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{p}"))
            .spawn()
            .map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        // Finder 的「选中该项」是 `open -R`。
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // 没有跨家文件管理器通用的「选中」入口，退回打开所在目录。
        open_in_os(path.parent().unwrap_or(path))
    }
}

/// 在指定目录打开终端（地址栏命令 / 右键「在终端中打开」）。
pub fn open_terminal(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let dir = path.to_string_lossy().into_owned();
        std::process::Command::new("wt.exe")
            .arg("-d")
            .arg(&dir)
            .spawn()
            .or_else(|_| {
                std::process::Command::new("cmd.exe")
                    .current_dir(&dir)
                    .spawn()
            })
            .map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-a", "Terminal"])
            .arg(path)
            .spawn()
            .map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux 没有统一入口：先问 freedesktop 的 alternatives 名，再挨个试常见几家。
        // 各家指定工作目录的参数不同（--working-directory / --cwd），统一用继承的 cwd。
        let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "没有可用的终端程序");
        for prog in [
            "x-terminal-emulator",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "xterm",
        ] {
            match std::process::Command::new(prog).current_dir(path).spawn() {
                Ok(_) => return Ok(()),
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumes_are_cached_until_ttl() {
        let sentinel = vec![Volume {
            root: PathBuf::from("/filemgr-cached-root"),
            letter: None,
            label: "cached".into(),
            fs_name: String::new(),
            total: 42,
            kind: VolumeKind::Fixed,
        }];
        *VOLUME_CACHE.lock().unwrap() = Some((Instant::now(), sentinel.clone()));
        let got = volumes();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].root, sentinel[0].root);
        assert_eq!(got[0].total, 42);

        // 过期后重新枚举，不应再返回哨兵值。
        *VOLUME_CACHE.lock().unwrap() =
            Some((Instant::now() - VOLUME_TTL - Duration::from_secs(1), sentinel));
        assert_ne!(volumes().first().map(|v| v.root.as_path()), Some(Path::new("/filemgr-cached-root")));
    }

    #[test]
    fn address_expands_tilde_and_dollar_home() {
        let Some(home) = known_folder_path(KnownFolder::Profile) else {
            return;
        };
        let tilde = parse_address("~/").unwrap();
        assert!(tilde.starts_with(&home), "tilde 应展开到个人目录: {tilde:?}");

        if let Some(v) = std::env::var_os("HOME") {
            let expected = format!("{}/Downloads", v.to_string_lossy().trim_end_matches('/'));
            assert_eq!(expand_vars("$HOME/Downloads"), expected);
            assert_eq!(expand_vars("${HOME}/Downloads"), expected);
        }
    }

    #[test]
    fn home_page_uses_real_profile_directory() {
        let home = home_path();
        assert!(!is_virtual(&home), "主页必须是真实目录: {home:?}");
        assert_eq!(parse_address("shell:home"), Some(home.clone()));
        assert_eq!(parse_address("主页"), Some(home.clone()));
        assert_eq!(address_text(&home), home.to_string_lossy());
        // 旧虚拟地址仍兼容成真实目录。
        assert_eq!(address_text(Path::new(HOME_VIRTUAL)), home.to_string_lossy());
        assert_eq!(parent_dir(Path::new(HOME_VIRTUAL)), Some(home));
        assert_eq!(
            address_text(Path::new(TRASH_VIRTUAL)),
            TRASH_VIRTUAL
        );
    }
}
