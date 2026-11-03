//! 位置模型：驱动器、已知文件夹、快速访问、面包屑与地址解析。

use std::path::{Path, PathBuf};

use super::entry::{FsEntry, Glyph};

/// 一个卷（盘符 / 挂载点）的容量信息。
#[derive(Clone, Debug)]
pub struct Volume {
    pub root: PathBuf,
    pub letter: Option<char>,
    pub label: String,
    pub fs_name: String,
    pub total: u64,
    pub free: u64,
    pub kind: VolumeKind,
}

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

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// 枚举所有卷。Windows 走 GetLogicalDrives，其它平台返回根目录。
pub fn volumes() -> Vec<Volume> {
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
            // 软盘/光驱未插盘时这两个调用会失败，失败即容量 0、标签空。
            let mut label_buf = [0u16; 128];
            let mut fs_buf = [0u16; 32];
            let mut serial = 0u32;
            let mut flags = 0u32;
            let mut label = String::new();
            let mut fs_name = String::new();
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
            let (mut free, mut total) = (0u64, 0u64);
            let mut avail = 0u64;
            unsafe {
                GetDiskFreeSpaceExW(
                    wroot.as_ptr(),
                    &mut avail,
                    &mut total,
                    &mut free,
                )
            };
            out.push(Volume {
                root: PathBuf::from(root),
                letter: Some(letter),
                label,
                fs_name,
                total,
                free,
                kind,
            });
        }
        out
    }
    #[cfg(not(windows))]
    {
        let (mut free, mut total) = (0u64, 0u64);
        std::fs::read_dir("/")
            .map(|_| {
                total = 0;
            })
            .ok();
        vec![Volume {
            root: PathBuf::from("/"),
            letter: None,
            label: String::new(),
            fs_name: String::new(),
            total,
            free,
            kind: VolumeKind::Fixed,
        }]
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
            let text = format!("{}, {}", v.kind.label(), v.fs_name);
            let mut e = FsEntry::virtual_dir(&name, v.root.clone(), &text);
            e.size = v.total;
            e
        })
        .collect()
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
    // 非 Windows（或 API 失败）时回落到 $HOME 下的同名目录。
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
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

/// 「主页」虚拟页：快速访问文件夹 + 最近位置由上层补充。
pub fn home_entries() -> Vec<FsEntry> {
    quick_access()
        .into_iter()
        .map(|(k, p)| FsEntry::virtual_dir(k.label(), p, "文件夹").with_glyph(k.glyph()))
        .collect()
}

pub const THIS_PC: &str = "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}";
pub const HOME_VIRTUAL: &str = "filemgr:home";

pub fn is_virtual(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("filemgr:") || s.starts_with("::")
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
pub fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {    let text = path.to_string_lossy();
    if text == HOME_VIRTUAL {
        return vec![("主页".to_string(), PathBuf::from(HOME_VIRTUAL))];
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
                    out.push(("\\".to_string(), PathBuf::from(&acc)));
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
    let text = expand_vars(raw.trim().trim_matches('"'));
    if text.is_empty() {
        return None;
    }
    let lower = text.to_lowercase();
    if lower == "shell:home" || lower == "主页" {
        return Some(PathBuf::from(HOME_VIRTUAL));
    }
    if lower == "shell:thispc" || lower == "此电脑" || lower == "shell:mycomputer" {
        return Some(PathBuf::from(THIS_PC));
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

fn expand_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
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
    norm_key(a) == norm_key(b)
}

pub fn norm_key(p: &Path) -> String {
    let mut s = p.to_string_lossy().replace('/', std::path::MAIN_SEPARATOR_STR);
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
    s
}

/// 上一级目录（到盘符根时返回 None，与资源管理器的向上按钮一致）。
pub fn parent_dir(p: &Path) -> Option<PathBuf> {
    if is_virtual(p) {
        return Some(PathBuf::from(HOME_VIRTUAL));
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
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// 打开文件/目录（交给系统默认程序）。compose-rs 没有 shell 集成，这里直接调用平台命令。
pub fn open_in_os(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        let p = path.to_string_lossy().into_owned();
        std::process::Command::new("explorer.exe").arg(p).spawn().map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(path).spawn().map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn().map(|_| ())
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
    #[cfg(not(windows))]
    {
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
    #[cfg(not(windows))]
    {
        std::process::Command::new("x-terminal-emulator")
            .current_dir(path)
            .spawn()
            .map(|_| ())
    }
}
