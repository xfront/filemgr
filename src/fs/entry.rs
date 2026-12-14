//! 文件系统条目模型：条目结构、类型判定（图标字形 + 中文类型名）、排序与过滤。

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// 路径是否是链接：Unix 符号链接，或 Windows 的 `.lnk` 快捷方式。
/// 侧栏树和列表角标共用，避免两处判定不一致。
pub fn is_link_path(path: &Path) -> bool {
    if std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return true;
    }
    #[cfg(windows)]
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
    {
        return true;
    }
    false
}

/// 解析 Windows `.lnk` 的目标路径，让快捷方式显示目标类型的图标。
/// 只读 LNK 二进制里的 LinkInfo（LocalBasePath + CommonPathSuffix），
/// 不初始化 COM：后台扫描线程也能安全调用，交叉编译时无需 ole32 vtable。
#[cfg(windows)]
fn lnk_target(path: &Path) -> Option<PathBuf> {
    let data = std::fs::read(path).ok()?;
    parse_lnk_target(&data, path)
}

/// 纯解析：给一段 LNK 字节和它自身路径，返回目标路径。
/// 与文件读取解耦，便于在非 Windows 上用合成字节测试。
#[cfg(any(windows, test))]
pub(crate) fn parse_lnk_target(data: &[u8], path: &Path) -> Option<PathBuf> {
    if data.len() < 76 {
        return None;
    }
    let header_size = u32::from_le_bytes(data[0..4].try_into().ok()?) as usize;
    if header_size != 0x4C {
        return None;
    }
    let flags = u32::from_le_bytes(data[20..24].try_into().ok()?);
    const HAS_LINK_TARGET_ID_LIST: u32 = 0x01;
    const HAS_LINK_INFO: u32 = 0x02;
    const HAS_NAME: u32 = 0x04;
    const HAS_RELATIVE_PATH: u32 = 0x08;
    const IS_UNICODE: u32 = 0x80;
    const VOLUME_ID_AND_LOCAL_BASE_PATH: u32 = 0x01;

    let mut off = 76usize;
    if flags & HAS_LINK_TARGET_ID_LIST != 0 {
        let n = u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?) as usize;
        off = off.checked_add(2 + n)?;
    }

    let mut target = None;
    if flags & HAS_LINK_INFO != 0 {
        let size = u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?) as usize;
        let info = data.get(off..off.checked_add(size)?)?;
        if info.len() >= 0x20 {
            let link_flags = u32::from_le_bytes(info[8..12].try_into().ok()?);
            if link_flags & VOLUME_ID_AND_LOCAL_BASE_PATH != 0 {
                let base_off = u32::from_le_bytes(info[16..20].try_into().ok()?) as usize;
                let suffix_off = u32::from_le_bytes(info[24..28].try_into().ok()?) as usize;
                let cstr = |start: usize| -> Option<String> {
                    let slice = info.get(start..)?;
                    let end = slice.iter().position(|&b| b == 0)?;
                    Some(String::from_utf8_lossy(&slice[..end]).into_owned())
                };
                if let (Some(base), Some(suffix)) = (cstr(base_off), cstr(suffix_off)) {
                    target = Some(PathBuf::from(format!("{base}{suffix}")));
                }
            }
        }
        off = off.checked_add(size)?;
    }

    // LinkInfo 没给绝对路径时退回 StringData 的 RELATIVE_PATH（相对 .lnk 所在目录）。
    let read_str = |off: &mut usize| -> Option<String> {
        let count = u16::from_le_bytes(data.get(*off..*off + 2)?.try_into().ok()?) as usize;
        *off += 2;
        let n = if flags & IS_UNICODE != 0 { count * 2 } else { count };
        let bytes = data.get(*off..*off + n)?;
        *off += n;
        Some(if flags & IS_UNICODE != 0 {
            let wide: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&wide)
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        })
    };
    if target.is_none() {
        if flags & HAS_NAME != 0 {
            let _ = read_str(&mut off);
        }
        if flags & HAS_RELATIVE_PATH != 0 {
            if let Some(rel) = read_str(&mut off) {
                if !rel.is_empty() {
                    return Some(path.parent()?.join(rel));
                }
            }
        }
    }
    target
}

#[cfg(unix)]
/// 同一目录里 uid 高度重复，用户名查询（getpwuid）按 uid 缓存一次即可。
/// 后台扫描线程也会读，因此用 Mutex 共享，而不是每线程一份。
static OWNER_CACHE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u32, String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// 列表里的一行（文件 / 文件夹）。全部为值类型，可在后台线程与 UI 线程之间搬运。
#[derive(Clone, Debug)]
pub struct FsEntry {
    pub name: String,
    /// 展示名：Linux `.desktop` 显示应用名（如「火焰截图」），Windows `.lnk` 去后缀。
    /// 为 None 时回退到 `name`；真实文件名/重命名/路径仍用 `name`。
    pub display_name: Option<String>,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_link: bool,
    pub hidden: bool,
    pub size: u64,
    /// 修改时间（Unix 毫秒）。
    pub mtime_ms: i64,
    /// 创建时间（Unix 毫秒，取不到为 0）。
    pub created_ms: i64,
    /// 文件所有者（Unix 用户名 / uid，Windows 账户名）。
    pub owner: String,
    /// 权限摘要（Unix 十位 mode，Windows 只读/可写）。
    pub permissions: String,
    /// 小写扩展名（不含点），目录为空串。
    pub ext: String,
    /// 虚拟条目（如「此电脑」页里的驱动器）没有真实磁盘大小。
    pub virtual_item: bool,
    /// 虚拟条目的类型文案（普通磁盘条目为 None）。
    pub virtual_type: Option<String>,
    /// 大小是否已确定（目录默认未确定，需「计算大小」）。
    pub size_known: bool,
    /// 虚拟页的图标覆盖（主页里的桌面/下载/图片…）。
    pub glyph: Option<Glyph>,
}

impl FsEntry {
    /// 虚拟页条目（主页 / 此电脑）：目录、无真实大小。
    pub fn virtual_dir(name: &str, path: PathBuf, type_text: &str) -> Self {
        let mtime_ms = std::fs::metadata(&path).map(|m| mtime_of(&m)).unwrap_or(0);
        Self {
            name: name.to_string(),
            display_name: None,
            path,
            is_dir: true,
            is_link: false,
            hidden: false,
            size: 0,
            mtime_ms,
            created_ms: 0,
            owner: String::new(),
            permissions: String::new(),
            ext: String::new(),
            virtual_item: true,
            virtual_type: Some(type_text.to_string()),
            size_known: false,
            glyph: None,
        }
    }

    /// 列表/网格展示用的名称；普通文件就是文件名，`.desktop` 为应用显示名。
    pub fn display_name(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }

    pub fn kind(&self) -> Glyph {
        self.glyph
            .unwrap_or_else(|| glyph_of(&self.ext, self.is_dir))
    }

    pub fn type_name(&self) -> String {
        if self.is_dir {
            if self.virtual_item {
                return self.virtual_type.clone().unwrap_or_else(|| "文件夹".into());
            }
            return "文件夹".into();
        }
        type_name_of(&self.ext)
    }
}

/// 图标字形：由 `ui::icons` 用 Canvas 画出来（Win11 风格的分色图标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Folder,
    Drive,
    Home,
    Desktop,
    Computer,
    Download,
    Trash,
    Document,
    Picture,
    Music,
    Video,
    Text,
    Code,
    Archive,
    /// Debian 软件包：默认矢量图标与 ZIP 区分，并支持从包内提取真实应用图标。
    Deb,
    Exec,
    Pdf,
    Word,
    Excel,
    Ppt,
    Font,
    Disk,
    Network,
    Unknown,
}

pub fn glyph_of(ext: &str, is_dir: bool) -> Glyph {
    if is_dir {
        return Glyph::Folder;
    }
    match ext {
        "" => Glyph::Unknown,
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" | "json" | "xml" | "yaml" | "yml"
        | "toml" => Glyph::Text,
        "rs" | "go" | "py" | "js" | "ts" | "jsx" | "tsx" | "c" | "h" | "cpp" | "hpp" | "java"
        | "kt" | "swift" | "rb" | "php" | "sh" | "bat" | "cmd" | "ps1" | "sql" | "html" | "css" => {
            Glyph::Code
        }
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" | "tiff" | "heic"
        | "avif" | "jxl" => Glyph::Picture,
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "opus" | "wma" | "mid" | "midi" => {
            Glyph::Music
        }
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "ts_video" => Glyph::Video,
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "cab" | "apk" | "jar"
        | "appimage" => Glyph::Archive,
        "deb" => Glyph::Deb,
        "iso" => Glyph::Disk,
        "exe" | "msi" | "app" | "com" => Glyph::Exec,
        "pdf" => Glyph::Pdf,
        "doc" | "docx" | "rtf" | "odt" => Glyph::Word,
        "xls" | "xlsx" | "csv" | "ods" => Glyph::Excel,
        "ppt" | "pptx" | "odp" => Glyph::Ppt,
        "ttf" | "otf" | "woff" | "woff2" => Glyph::Font,
        "lnk" => Glyph::Unknown,
        _ => Glyph::Unknown,
    }
}

/// 预览面板按压缩包目录树展示的图标类型：普通压缩包与 Debian 包。
/// deb 有独立字形，但仍复用同一套压缩包目录预览。
pub fn is_archive_preview(g: Glyph) -> bool {
    matches!(g, Glyph::Archive | Glyph::Deb)
}

pub fn type_name_of(ext: &str) -> String {
    let s = match ext {
        "" => "文件",
        "txt" => "文本文档",
        "md" => "Markdown 文件",
        "log" => "日志文件",
        "json" | "xml" | "yaml" | "yml" | "toml" | "ini" | "cfg" | "conf" => "配置/数据文件",
        "rs" | "go" | "py" | "js" | "ts" | "jsx" | "tsx" | "c" | "h" | "cpp" | "hpp" | "java"
        | "kt" | "swift" | "rb" | "php" | "sql" => "源代码文件",
        "sh" | "bat" | "cmd" | "ps1" => "脚本文件",
        "html" | "css" => "网页文件",
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "tiff" | "heic" | "avif"
        | "jxl" => "图片文件",
        "svg" => "可缩放矢量图形",
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "opus" | "wma" | "mid" | "midi" => {
            "音频文件"
        }
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" => "视频文件",
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "cab" | "deb" => "压缩文件",
        "iso" => "光盘映像文件",
        "apk" | "jar" => "Java/Android 归档",
        "exe" => "应用程序",
        "msi" => "Windows Installer 包",
        "dll" => "应用程序扩展",
        "pdf" => "PDF 文档",
        "doc" | "docx" | "rtf" | "odt" => "文档",
        "xls" | "xlsx" | "csv" | "ods" => "电子表格",
        "ppt" | "pptx" | "odp" => "演示文稿",
        "ttf" | "otf" | "woff" | "woff2" => "字体文件",
        "lnk" => "快捷方式",
        _ => "文件",
    };
    s.to_string()
}

/// 排序键（对应工具栏「排序方式」）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Modified,
    Type,
    Size,
    Permissions,
    Owner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortSpec {
    pub key: SortKey,
    pub asc: bool,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            asc: true,
            folders_first: true,
        }
    }
}

/// 名称的「数字感知」比较：`1.png` < `2.png` < `10.png`。
fn cmp_nat(a: &str, b: &str) -> Ordering {
    let (av, bv) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    while i < av.len() && j < bv.len() {
        let (ca, cb) = (av[i], bv[j]);
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let si = i;
            while i < av.len() && av[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < bv.len() && bv[j].is_ascii_digit() {
                j += 1;
            }
            let na = &a[si..i];
            let nb = &b[sj..j];
            let ta = na.trim_start_matches('0');
            let tb = nb.trim_start_matches('0');
            match ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb)) {
                Ordering::Equal => {}
                o => return o,
            }
        } else {
            match ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase()) {
                Ordering::Equal => {}
                o => return o,
            }
            i += 1;
            j += 1;
        }
    }
    (av.len() - i).cmp(&(bv.len() - j))
}

/// 两条目按 `spec` 比较（列表排序与表头点击都走这里）。
pub fn cmp_entries(a: &FsEntry, b: &FsEntry, spec: SortSpec) -> Ordering {
    if spec.folders_first && a.is_dir != b.is_dir {
        return if a.is_dir {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let o = match spec.key {
        SortKey::Name => cmp_nat(a.display_name(), b.display_name()),
        SortKey::Modified => a.mtime_ms.cmp(&b.mtime_ms),
        SortKey::Type => cmp_nat(&a.type_name(), &b.type_name())
            .then_with(|| cmp_nat(a.display_name(), b.display_name())),
        SortKey::Size => {
            let (sa, sb) = (
                if a.size_known { a.size } else { 0 },
                if b.size_known { b.size } else { 0 },
            );
            sa.cmp(&sb)
                .then_with(|| cmp_nat(a.display_name(), b.display_name()))
        }
        SortKey::Permissions => cmp_nat(&a.permissions, &b.permissions)
            .then_with(|| cmp_nat(a.display_name(), b.display_name())),
        SortKey::Owner => cmp_nat(&a.owner, &b.owner)
            .then_with(|| cmp_nat(a.display_name(), b.display_name())),
    };
    if spec.asc { o } else { o.reverse() }
}

/// 下标数组版排序（视图层用，避免搬运条目本体）。
pub fn sort_indices(idx: &mut [usize], entries: &[FsEntry], spec: SortSpec) {
    idx.sort_by(|&a, &b| cmp_entries(&entries[a], &entries[b], spec));
}

/// 「筛选器」分类（工具栏筛选器下拉）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    All,
    Folder,
    Document,
    Image,
    Music,
    Video,
    Archive,
    Exec,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "所有项",
            Self::Folder => "文件夹",
            Self::Document => "文档",
            Self::Image => "图片",
            Self::Music => "音乐",
            Self::Video => "视频",
            Self::Archive => "压缩文件",
            Self::Exec => "应用程序",
        }
    }

    pub fn accepts(self, e: &FsEntry) -> bool {
        match self {
            Self::All => true,
            Self::Folder => e.is_dir,
            Self::Document => matches!(
                e.kind(),
                Glyph::Text | Glyph::Pdf | Glyph::Word | Glyph::Excel | Glyph::Ppt
            ),
            Self::Image => e.kind() == Glyph::Picture,
            Self::Music => e.kind() == Glyph::Music,
            Self::Video => e.kind() == Glyph::Video,
            Self::Archive => is_archive_preview(e.kind()),
            Self::Exec => e.kind() == Glyph::Exec,
        }
    }
}

/// 搜索/过滤：支持 `*.rs` 通配与子串匹配，目录始终参与匹配其自身名字。
pub fn matches_query(e: &FsEntry, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let q = query.trim().to_lowercase();
    if q.starts_with('.') || q.contains('*') {
        let pat = if q.starts_with('.') {
            format!("*{q}")
        } else {
            q.clone()
        };
        return glob_match(&pat, &e.name.to_lowercase())
            || e.display_name.as_deref().is_some_and(|d| glob_match(&pat, &d.to_lowercase()));
    }
    e.name.to_lowercase().contains(&q)
        || e.display_name.as_deref().is_some_and(|d| d.to_lowercase().contains(&q))
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut star_t) = (usize::MAX, 0usize);
    let pb = pattern.as_bytes();
    let tb = text.as_bytes();
    while t < tb.len() {
        if p < pb.len() && (pb[p] == tb[t] || pb[p] == b'?') {
            p += 1;
            t += 1;
        } else if p < pb.len() && pb[p] == b'*' {
            star = p;
            star_t = t;
            p += 1;
        } else if star != usize::MAX {
            p = star + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pb.len() && pb[p] == b'*' {
        p += 1;
    }
    p == pb.len()
}

/// 修改时间（Unix 毫秒），取不到时为 0。
fn mtime_of(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 文件所有者：Unix 取 pw_name（失败退回 uid），Windows 从安全描述符反查账户名。
#[cfg(unix)]
pub fn owner_of(_path: &Path, md: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    let uid = md.uid();
    if let Some(name) = OWNER_CACHE.lock().unwrap().get(&uid).cloned() {
        return name;
    }
    // macOS 的 getpwuid 返回共享缓冲，多线程扫描会串名；getpwuid_r 才安全。
    let name = unsafe {
        let mut pwd: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0 as libc::c_char; 16 * 1024];
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let ok = libc::getpwuid_r(
            uid,
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        );
        if ok == 0 && !result.is_null() && !pwd.pw_name.is_null() {
            let name = std::ffi::CStr::from_ptr(pwd.pw_name).to_string_lossy();
            if !name.is_empty() {
                name.into_owned()
            } else {
                uid.to_string()
            }
        } else {
            uid.to_string()
        }
    };
    OWNER_CACHE.lock().unwrap().insert(uid, name.clone());
    name
}

#[cfg(windows)]
pub fn owner_of(path: &Path, _md: &std::fs::Metadata) -> String {
    use windows_sys::Win32::Security::{
        GetFileSecurityW, GetSecurityDescriptorOwner, LookupAccountSidW, OWNER_SECURITY_INFORMATION,
    };
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut len = 0u32;
        if GetFileSecurityW(
            wide.as_ptr(),
            OWNER_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut len,
        ) != 0
            || len == 0
        {
            return String::new();
        }
        let mut buf = vec![0u8; len as usize];
        if GetFileSecurityW(
            wide.as_ptr(),
            OWNER_SECURITY_INFORMATION,
            buf.as_mut_ptr().cast(),
            len,
            &mut len,
        ) == 0
        {
            return String::new();
        }
        let mut sid: windows_sys::Win32::Security::PSID = std::ptr::null_mut();
        let mut defaulted = 0;
        if GetSecurityDescriptorOwner(buf.as_mut_ptr().cast(), &mut sid, &mut defaulted) == 0
            || sid.is_null()
        {
            return String::new();
        }
        let mut name_len = 0u32;
        let mut domain_len = 0u32;
        let mut usage = 0i32;
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            std::ptr::null_mut(),
            &mut name_len,
            std::ptr::null_mut(),
            &mut domain_len,
            &mut usage,
        );
        if name_len == 0 {
            return String::new();
        }
        let mut name = vec![0u16; name_len as usize];
        let mut domain = vec![0u16; domain_len as usize];
        let ok = LookupAccountSidW(
            std::ptr::null(),
            sid,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut usage,
        );
        if ok == 0 {
            return String::new();
        }
        let text = String::from_utf16_lossy(&name[..name_len as usize]);
        let domain_text = String::from_utf16_lossy(&domain[..domain_len as usize]);
        if domain_text.is_empty() || text.eq_ignore_ascii_case(&domain_text) {
            text
        } else {
            format!("{domain_text}\\{text}")
        }
    }
}

/// 权限摘要：Unix 输出 `drwxr-xr-x` 这样的十位 mode；Windows 只有粗粒度的只读位。
#[cfg(unix)]
pub fn permissions_of(md: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    let mode = md.mode();
    let mut out = String::with_capacity(10);
    out.push(if md.is_dir() {
        'd'
    } else if md.file_type().is_symlink() {
        'l'
    } else {
        '-'
    });
    for (bit, ch) in [
        (0o400u32, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ] {
        out.push(if mode & bit != 0 { ch } else { '-' });
    }
    out
}

#[cfg(windows)]
pub fn permissions_of(md: &std::fs::Metadata) -> String {
    if md.permissions().readonly() {
        "只读".into()
    } else {
        "可写".into()
    }
}

/// 解析 `.desktop` 的 `[Desktop Entry]` 段里的应用显示名，供列表/桌面对齐 Linux 桌面。
/// 只取 `[Desktop Entry]` 主段，跳过后面的 `[Desktop Action ...]` 子段（那些 Name 是动作名）；
/// 按当前语言优先 `Name[<lang>]`（如 `Name[zh_CN]`），再回退到无后缀的 `Name=`。
/// 纯文件读取，不碰 MainCell，可在后台扫描线程调用。
pub fn desktop_display_name(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let lang = std::env::var("LANG")
        .ok()
        .and_then(|v| v.split('.').next().map(|s| s.to_string()))
        .unwrap_or_default();
    let mut in_entry = false;
    let mut plain = None;
    let mut localized = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Name=") {
            let v = rest.trim();
            if !v.is_empty() && plain.is_none() {
                plain = Some(v.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("Name[") {
            if let Some((tag, value)) = rest.split_once("]=") {
                let v = value.trim();
                if v.is_empty() {
                    continue;
                }
                if !lang.is_empty() && tag == lang {
                    localized = Some(v.to_string());
                } else if tag == "zh_CN" && localized.is_none() {
                    localized = Some(v.to_string());
                }
            }
        }
        if localized.is_some() {
            break;
        }
    }
    localized.or(plain)
}

/// 从 `std::fs::DirEntry` 构造条目（`fill_metadata` 走一次 metadata 系统调用）。
pub fn entry_from(de: &std::fs::DirEntry) -> FsEntry {
    let path = de.path();
    let raw_name = de.file_name().to_string_lossy().into_owned();
    // Windows 资源管理器对 .lnk 隐藏扩展名：显示「idea64」而不是「idea64.lnk」。
    #[cfg(windows)]
    let name = raw_name
        .strip_suffix(".lnk")
        .or_else(|| raw_name.strip_suffix(".LNK"))
        .map(|s| s.to_string())
        .unwrap_or_else(|| raw_name.clone());
    #[cfg(not(windows))]
    let name = raw_name;
    let md = de.metadata();
    // DirEntry::metadata() 在 Unix 上不跟随符号链接：/bin、/lib 这类「指向目录的链接」
    // 会被当成文件；侧栏 child_dirs 用 path.is_dir() 跟随链接，两边就对不上了。
    // 目录判定和文件属性都取链接目标，只有 is_link 仍看链接本身。
    let follow = std::fs::metadata(&path).ok();
    let is_dir = follow.as_ref().map(|m| m.is_dir()).unwrap_or(false);
    let ext = if is_dir {
        String::new()
    } else {
        path.extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let info = follow.as_ref().or_else(|| md.as_ref().ok());
    let (size, mtime_ms) = match info {
        Some(m) => {
            let t = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            (if m.is_file() { m.len() } else { 0 }, t)
        }
        None => (0, 0),
    };
    let is_link = is_link_path(&path);
    // 快捷方式显示目标的图标：Windows .lnk 解析目标，Unix 符号链接读 link 目标。
    // 目标不存在时退回按 .lnk 自身扩展名（Unknown），不会让列表崩掉。
    let link_glyph = if is_link {
        #[cfg(windows)]
        let target = if ext.eq_ignore_ascii_case("lnk") {
            lnk_target(&path)
        } else {
            std::fs::read_link(&path).ok()
        };
        #[cfg(unix)]
        let target = std::fs::read_link(&path).ok();
        target.and_then(|t| {
            let t_ext = t
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            Some(glyph_of(&t_ext, t.is_dir()))
        })
    } else {
        None
    };
    let hidden = is_hidden(&path, &name);
    let created_ms = info
        .and_then(|m| m.created().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let owner = info.map(|m| owner_of(&path, m)).unwrap_or_default();
    let permissions = info.map(permissions_of).unwrap_or_default();
    // Linux 桌面上 .desktop 显示应用名（Name[zh_CN] / Name=），Windows .lnk 已去掉后缀。
    let desktop_name = if ext == "desktop" {
        desktop_display_name(&path)
    } else {
        None
    };
    FsEntry {
        name,
        display_name: desktop_name,
        path,
        is_dir,
        is_link,
        hidden,
        size,
        mtime_ms,
        created_ms,
        owner,
        permissions,
        ext,
        virtual_item: false,
        virtual_type: None,
        size_known: !is_dir,
        glyph: link_glyph,
    }
}

#[cfg(windows)]
fn is_hidden(path: &Path, name: &str) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetFileAttributesW;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    if name.starts_with('.') {
        return true;
    }
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let attr = unsafe { GetFileAttributesW(wide.as_ptr()) };
    attr != windows_sys::Win32::Storage::FileSystem::INVALID_FILE_ATTRIBUTES
        && (attr & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0
}

#[cfg(not(windows))]
fn is_hidden(_path: &Path, name: &str) -> bool {
    name.starts_with('.')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 合成一个只含 LinkInfo 的最小 LNK：LocalBasePath = "C:\\Users\\me\\Project"，
    /// CommonPathSuffix = ".lnk" 之外的目标后缀，拼出完整目标路径。
    #[test]
    fn parse_lnk_target_reads_local_base_path_and_suffix() {
        let mut data = vec![0u8; 76];
        data[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        // flags: HasLinkInfo
        data[20..24].copy_from_slice(&0x02u32.to_le_bytes());
        // LinkInfo 从偏移 76 开始，长度 0x40。
        let info_off = 76usize;
        let mut info = vec![0u8; 0x40];
        info[0..4].copy_from_slice(&(0x40u32).to_le_bytes());
        info[4..8].copy_from_slice(&(0x1Cu32).to_le_bytes());
        let base = b"C:\\Users\\me\\Project\0";
        let suffix = b"\\bin\\app.exe\0";
        // link_flags: VolumeIDAndLocalBasePath
        info[8..12].copy_from_slice(&0x01u32.to_le_bytes());
        let base_off = 0x1Cusize;
        let suffix_off = base_off + base.len();
        info[16..20].copy_from_slice(&(base_off as u32).to_le_bytes());
        info[24..28].copy_from_slice(&(suffix_off as u32).to_le_bytes());
        info[base_off..base_off + base.len()].copy_from_slice(base);
        info[suffix_off..suffix_off + suffix.len()].copy_from_slice(suffix);
        data.extend_from_slice(&info);

        // 只检查解析到的目标路径：这个合成字节序列里 LinkInfo 是有效的。
        let got = parse_lnk_target(&data, Path::new("C:/Desktop/shortcut.lnk"));
        assert!(got.is_some(), "应解析出目标路径");
        let s = got.unwrap().to_string_lossy().into_owned();
        assert!(s.contains("Project"), "目标应含 LocalBasePath：{s}");
        assert!(s.contains("app.exe"), "目标应含 CommonPathSuffix：{s}");
        assert_eq!(info_off, 76, "LinkInfo 偏移固定");
    }

    #[test]
    fn desktop_display_name_prefers_localized_and_ignores_actions() {
        let dir = std::env::temp_dir().join(format!("filemgr-desktop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("org.flameshot.Flameshot.desktop");
        std::fs::write(
            &file,
            "[Desktop Entry]\nName=Flameshot\nName[zh_CN]=火焰截图\nIcon=org.flameshot.Flameshot\n\
             [Desktop Action config]\nName=Configure\nName[zh_CN]=配置\n",
        )
        .unwrap();
        let got = desktop_display_name(&file).expect("应解析出应用显示名");
        assert_eq!(got, "火焰截图");
        assert_eq!(desktop_display_name(&dir.join("missing.desktop")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
