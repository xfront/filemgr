//! 文件系统条目模型：条目结构、类型判定（图标字形 + 中文类型名）、排序与过滤。

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// 列表里的一行（文件 / 文件夹）。全部为值类型，可在后台线程与 UI 线程之间搬运。
#[derive(Clone, Debug)]
pub struct FsEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_link: bool,
    pub hidden: bool,
    pub size: u64,
    /// 修改时间（Unix 毫秒）。
    pub mtime_ms: i64,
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
            path,
            is_dir: true,
            is_link: false,
            hidden: false,
            size: 0,
            mtime_ms,
            ext: String::new(),
            virtual_item: true,
            virtual_type: Some(type_text.to_string()),
            size_known: false,
            glyph: None,
        }
    }

    /// 覆盖图标字形（只用于虚拟页条目）。
    pub fn with_glyph(mut self, g: Glyph) -> Self {
        self.glyph = Some(g);
        self
    }

    pub fn kind(&self) -> Glyph {
        self.glyph.unwrap_or_else(|| glyph_of(&self.ext, self.is_dir))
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
    Download,
    Document,
    Picture,
    Music,
    Video,
    Text,
    Code,
    Archive,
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
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" | "json" | "xml" | "yaml" | "yml" | "toml" => {
            Glyph::Text
        }
        "rs" | "go" | "py" | "js" | "ts" | "jsx" | "tsx" | "c" | "h" | "cpp" | "hpp" | "java"
        | "kt" | "swift" | "rb" | "php" | "sh" | "bat" | "cmd" | "ps1" | "sql" | "html" | "css" => {
            Glyph::Code
        }
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "svg" | "tiff" | "heic" | "avif" | "jxl" => {
            Glyph::Picture
        }
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "opus" | "wma" | "mid" | "midi" => Glyph::Music,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "ts_video" => Glyph::Video,
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "iso" | "cab" | "apk" | "jar" => {
            Glyph::Archive
        }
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
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "tiff" | "heic" | "avif" | "jxl" => {
            "图片文件"
        }
        "svg" => "可缩放矢量图形",
        "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "opus" | "wma" | "mid" | "midi" => "音频文件",
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" => "视频文件",
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "cab" => "压缩文件",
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortSpec {
    pub key: SortKey,
    pub asc: bool,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self { key: SortKey::Name, asc: true, folders_first: true }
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
        return if a.is_dir { Ordering::Less } else { Ordering::Greater };
    }
    let o = match spec.key {
        SortKey::Name => cmp_nat(&a.name, &b.name),
        SortKey::Modified => a.mtime_ms.cmp(&b.mtime_ms),
        SortKey::Type => cmp_nat(&a.type_name(), &b.type_name())
            .then_with(|| cmp_nat(&a.name, &b.name)),
        SortKey::Size => {
            let (sa, sb) = (if a.size_known { a.size } else { 0 }, if b.size_known { b.size } else { 0 });
            sa.cmp(&sb).then_with(|| cmp_nat(&a.name, &b.name))
        }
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
            Self::Document => matches!(e.kind(), Glyph::Text | Glyph::Pdf | Glyph::Word | Glyph::Excel | Glyph::Ppt),
            Self::Image => e.kind() == Glyph::Picture,
            Self::Music => e.kind() == Glyph::Music,
            Self::Video => e.kind() == Glyph::Video,
            Self::Archive => e.kind() == Glyph::Archive,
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
        let pat = if q.starts_with('.') { format!("*{q}") } else { q.clone() };
        return glob_match(&pat, &e.name.to_lowercase());
    }
    e.name.to_lowercase().contains(&q)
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

/// 从 `std::fs::DirEntry` 构造条目（`fill_metadata` 走一次 metadata 系统调用）。
pub fn entry_from(de: &std::fs::DirEntry) -> FsEntry {
    let path = de.path();
    let name = de
        .file_name()
        .to_string_lossy()
        .into_owned();
    let md = de.metadata();
    let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(path.is_dir());
    let ext = if is_dir {
        String::new()
    } else {
        path.extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let (size, mtime_ms) = match md.as_ref() {
        Ok(m) => {
            let t = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            (if m.is_file() { m.len() } else { 0 }, t)
        }
        Err(_) => (0, 0),
    };
    let is_link = md.as_ref().map(|m| m.file_type().is_symlink()).unwrap_or(false);
    let hidden = is_hidden(&path, &name);
    FsEntry {
        name,
        path,
        is_dir,
        is_link,
        hidden,
        size,
        mtime_ms,
        ext,
        virtual_item: false,
        virtual_type: None,
        size_known: !is_dir,
        glyph: None,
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
