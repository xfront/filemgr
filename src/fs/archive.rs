//! 压缩包预览：枚举 ZIP/TAR/7z/RAR 的条目，生成带累计大小的目录树。
//!
//! 由 `fs::preview::ArchiveProvider` 在后台线程调用 `build_with_cancel()`，
//! 结果只用于预览面板，不改变 MVI 模型；切文件时令牌取消让枚举及时停下。

use std::ffi::OsStr;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use rustmp::runtime::prelude::CancelToken;

use backhand::compression::{CompressionAction, Compressor, DefaultCompressor};
use backhand::kind::Kind;
use backhand::{BackhandError, FilesystemCompressor, FilesystemReader, InnerNode, SuperBlock};

/// 树节点：`size` 对文件是自身大小，对目录是所有后代大小之和。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ArchiveNode {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub children: Vec<ArchiveNode>,
}

/// 一次预览的完整结果。`error` 有值时只显示错误提示。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ArchivePreview {
    pub path: PathBuf,
    pub nodes: Vec<ArchiveNode>,
    pub total: u64,
    pub count: usize,
    pub truncated: bool,
    pub error: Option<String>,
}

const MAX_ENTRIES: usize = 20000;
/// 达到 512 MB 的压缩包不做目录预览：枚举巨型包的条目会长时间占着后台线程。
/// 用十进制 512 MB 而非 512 MiB：`human_size` 会把 511.x MiB 四舍五入显示成「512 MB」，
/// 按 MiB 判会让用户看着「512 MB」的文件仍然卡在解析中。
const MAX_PREVIEW_BYTES: u64 = 512 * 1000 * 1000;

/// 包内图标提取的独立上限：需要把整份 tar 解包到内存，保持 100 MB 避免大包卡顿。
/// 与预览上限解耦：预览放宽到 512 MB，但 100 MB 以上的包一律回退默认矢量图标。
const MAX_ICON_BYTES: u64 = 100 * 1000 * 1000;

/// 是否超过压缩包目录预览的大小上限。
pub(crate) fn is_oversized_preview(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() >= MAX_PREVIEW_BYTES)
}

/// 是否超过包内图标提取的大小上限。大包跳过解包，调用方回退默认矢量字形。
pub(crate) fn is_oversized_icon(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.len() >= MAX_ICON_BYTES)
}

/// 该扩展名是否有内置解析器；WASM 插件仍可按自己的优先级接管。
pub fn supported(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_else(|| OsStr::new(""))
        .to_string_lossy()
        .to_lowercase();
    // 必须与 entry::glyph_of 判为 Glyph::Archive 的扩展名一致：否则预览面板会认为
    // 这是压缩包、一直等解析回执，而这里却不接管，永远停在「正在解析压缩包…」。
    let names = [
        ".zip", ".apk", ".jar", ".aar", ".war", ".ear", ".tar", ".tar.gz", ".tgz", ".7z", ".rar",
        ".gz", ".bz2", ".xz", ".zst", ".cab", ".appimage", ".deb",
    ];
    names.iter().any(|s| name.ends_with(s))
}

/// 带取消检查点的构建：压缩包条目多时切文件应立即停下，不白耗后台线程。
pub(crate) fn build_with_cancel(path: &Path, cancel: &CancelToken) -> ArchivePreview {
    let empty = || ArchivePreview {
        path: path.to_path_buf(),
        nodes: Vec::new(),
        total: 0,
        count: 0,
        truncated: false,
        error: None,
    };
    // 超限只回词典 key，译文由主线程绘制时取（后台不碰 i18n）。
    if is_oversized_preview(path) {
        let mut preview = empty();
        preview.error = Some("压缩包超过 512MB，未预览内容".into());
        return preview;
    }
    let name = path
        .file_name()
        .unwrap_or_else(|| OsStr::new(""))
        .to_string_lossy()
        .to_lowercase();
    if cancel.is_cancelled() {
        return empty();
    }
    // APK / JAR / AAR / WAR / EAR 本质都是 ZIP，只是扩展名不同。
    let zip_names = [".zip", ".apk", ".jar", ".aar", ".war", ".ear"];
    let parsed = if zip_names.iter().any(|s| name.ends_with(s)) {
        read_zip(path, cancel)
    } else if name.ends_with(".tar") {
        read_tar(path, false, cancel)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        read_tar(path, true, cancel)
    } else if name.ends_with(".7z") {
        read_7z(path, cancel)
    } else if name.ends_with(".rar") {
        read_rar(path, cancel)
    } else if name.ends_with(".appimage") {
        read_appimage(path, cancel)
    } else if name.ends_with(".deb") {
        read_deb(path, cancel)
    } else {
        // 返回词典 key，译文放到主线程绘制时再取；后台线程不碰全局语言状态。
        Err("暂不支持该压缩包预览".to_string())
    };
    if cancel.is_cancelled() {
        return empty();
    }

    match parsed {
        Ok((mut nodes, count, truncated)) => {
            let total = finalize(&mut nodes);
            let mut out = empty();
            out.nodes = nodes;
            out.total = total;
            out.count = count;
            out.truncated = truncated;
            out
        }
        Err(err) => {
            let mut out = empty();
            out.error = Some(err);
            out
        }
    }
}

/// ZIP 条目名解码：先按 UTF-8，失败再按 GBK（中文 Windows 压缩工具普遍用 GBK，
/// 且没有设置 UTF-8 标志位，zip crate 会退回 CP437 导致中文乱码）。
/// 用原始字节自己解码，而不是 item.name()/enclosed_name() 的 CP437 结果。
fn decode_zip_name(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    // encoding_rs 的 GBK 在无合法双字节序列时会插入替换字符，但比 CP437 乱码可读得多。
    let (s, _, _) = encoding_rs::GBK.decode(raw);
    s.into_owned()
}

fn read_zip(path: &Path, cancel: &CancelToken) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;
    for i in 0..archive.len() {
        if cancel.is_cancelled() {
            return Ok((nodes, count, truncated));
        }
        if count >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        let item = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = decode_zip_name(item.name_raw());
        // archive_parts 只取 Normal 段，自动过滤绝对路径、`.`/`..` 与盘符前缀。
        let parts = archive_parts(&name);
        if parts.is_empty() {
            continue;
        }
        let is_dir = item.is_dir();
        let size = if is_dir { 0 } else { item.size() };
        insert(&mut nodes, &parts, size, is_dir);
        if !is_dir {
            count += 1;
        }
    }
    Ok((nodes, count, truncated))
}

/// TAR 条目 → 目录树。`R` 可以是原始文件、gzip/xz/zstd/bzip2 解码流，
/// 供 `.tar` / `.tar.gz` / `.deb` 内的 `data.tar.*` 共用。
fn read_tar_from<R: Read>(reader: R, cancel: &CancelToken) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let mut archive = tar::Archive::new(reader);
    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;
    for entry in archive.entries().map_err(|e| e.to_string())? {
        if cancel.is_cancelled() {
            return Ok((nodes, count, truncated));
        }
        if count >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        let entry = entry.map_err(|e| e.to_string())?;
        let parts = path_parts(&entry.path().map_err(|e| e.to_string())?);
        if parts.is_empty() {
            continue;
        }
        let is_dir = entry.header().entry_type().is_dir();
        let size = if is_dir { 0 } else { entry.header().size().unwrap_or(0) };
        insert(&mut nodes, &parts, size, is_dir);
        if !is_dir {
            count += 1;
        }
    }
    Ok((nodes, count, truncated))
}

fn read_tar(path: &Path, gz: bool, cancel: &CancelToken) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if gz {
        read_tar_from(flate2::read::GzDecoder::new(file), cancel)
    } else {
        read_tar_from(file, cancel)
    }
}

/// 定位 ar 归档（`.deb`）里的 `data.tar.*` 成员，返回 `(成员名, 数据起始偏移, 长度)`。
///
/// ar 格式：`!<arch>\n` 后跟若干 60 字节头，头里 `name[16] ... size[10] `\``，
/// 成员数据紧跟头部、按偶数字节补齐。Debian 包的真正文件树在 `data.tar.*` 成员。
fn find_ar_member(path: &Path, wanted: &str) -> Result<(String, u64, u64), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut magic = [0u8; 8];
    file.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if &magic != b"!<arch>\n" {
        return Err("不是有效的 ar 归档".to_string());
    }
    loop {
        let mut header = [0u8; 60];
        match file.read(&mut header) {
            Ok(0) => break,
            Ok(60) => {}
            _ => return Err("ar 头损坏".to_string()),
        }
        if &header[58..60] != b"`\n" {
            return Err("ar 头损坏".to_string());
        }
        let name = String::from_utf8_lossy(&header[..16]).trim().trim_end_matches('/').to_string();
        let size_text = String::from_utf8_lossy(&header[48..58]);
        let size: u64 = size_text.trim().parse().map_err(|_| "ar 成员长度无效".to_string())?;
        let data_start = file.stream_position().map_err(|e| e.to_string())?;
        if name.starts_with(wanted) {
            return Ok((name, data_start, size));
        }
        // 跳过本成员数据 + 奇数长度的补齐字节。
        file.seek(SeekFrom::Start(data_start + size + size % 2))
            .map_err(|e| e.to_string())?;
    }
    Err("ar 归档中未找到 data.tar".to_string())
}

/// 取 `.deb` 内 `data.tar.*` 解码后的完整 tar 字节。
///
/// 目录预览与包内图标提取共用这一层：两者都要遍历同一份 tar，
/// 避免各自重复解析 ar 头与解压。~512MB 预览上限由 `build_with_cancel` 保证；
/// 图标提取另走 100MB 上限，不会解包大包。
pub(crate) fn deb_data_tar(path: &Path) -> Result<Vec<u8>, String> {
    let (name, start, size) = find_ar_member(path, "data.tar")?;
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    // 按成员长度读取，避免把 control.tar 等无关内容也读进内存。
    let mut data = vec![0u8; usize::try_from(size).map_err(|_| "ar 成员过大".to_string())?];
    file.read_exact(&mut data).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    if name.ends_with(".gz") {
        flate2::read::GzDecoder::new(&data[..])
            .read_to_end(&mut out)
            .map_err(|e| e.to_string())?;
    } else if name.ends_with(".xz") {
        lzma_rs::xz_decompress(&mut &data[..], &mut out).map_err(|e| format!("xz 解码失败：{e}"))?;
    } else if name.ends_with(".zst") {
        ruzstd::decoding::StreamingDecoder::new(&data[..])
            .map_err(|e| format!("zstd 解码失败：{e}"))?
            .read_to_end(&mut out)
            .map_err(|e| e.to_string())?;
    } else if name.ends_with(".bz2") {
        bzip2::read::BzDecoder::new(&data[..])
            .read_to_end(&mut out)
            .map_err(|e| e.to_string())?;
    } else {
        out = data;
    }
    Ok(out)
}

/// Debian 包预览：从 ar 的 `data.tar.*` 成员读目录树，按后缀选解码器。
fn read_deb(path: &Path, cancel: &CancelToken) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    if cancel.is_cancelled() {
        return Ok((Vec::new(), 0, false));
    }
    let data = deb_data_tar(path)?;
    read_tar_from(Cursor::new(data), cancel)
}

fn read_7z(path: &Path, cancel: &CancelToken) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let archive = sevenz_rust::Archive::open(path).map_err(|e| e.to_string())?;
    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;
    for file in &archive.files {
        if cancel.is_cancelled() {
            return Ok((nodes, count, truncated));
        }
        if count >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        if file.is_anti_item() {
            continue;
        }
        let parts = archive_parts(file.name());
        if parts.is_empty() {
            continue;
        }
        let is_dir = file.is_directory();
        let size = if is_dir { 0 } else { file.size() };
        insert(&mut nodes, &parts, size, is_dir);
        if !is_dir {
            count += 1;
        }
    }
    Ok((nodes, count, truncated))
}

struct ListEntry {
    parts: Vec<String>,
    size: u64,
    is_dir: bool,
}

fn flush_list_entry(
    nodes: &mut Vec<ArchiveNode>,
    count: &mut usize,
    entry: &mut Option<ListEntry>,
) {
    let Some(item) = entry.take() else { return };
    if item.parts.is_empty() {
        return;
    }
    insert(nodes, &item.parts, item.size, item.is_dir);
    if !item.is_dir {
        *count += 1;
    }
}

/// 7z/RAR 共用的列表解析：RAR 走系统 7z 命令，避免引入需要原生 unrar 库的依赖。
fn read_rar(path: &Path, cancel: &CancelToken) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let output = seven_zip_list(path)?;
    let text = String::from_utf8_lossy(&output);
    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut current: Option<ListEntry> = None;
    for line in text.lines() {
        if cancel.is_cancelled() {
            return Ok((nodes, count, false));
        }
        let line = line.trim();
        if let Some(value) = line.strip_prefix("Path = ") {
            if count >= MAX_ENTRIES {
                break;
            }
            flush_list_entry(&mut nodes, &mut count, &mut current);
            let normalized = value.replace('\\', "/");
            let is_dir = normalized.ends_with('/');
            current = Some(ListEntry {
                parts: archive_parts(&normalized),
                size: 0,
                is_dir,
            });
        } else if let Some(value) = line.strip_prefix("Size = ") {
            if let Some(entry) = current.as_mut() {
                entry.size = value.trim().parse().unwrap_or(0);
            }
        } else if let Some(value) = line.strip_prefix("Attributes = ") {
            if let Some(entry) = current.as_mut() {
                entry.is_dir |= value.contains('D');
            }
        }
    }
    flush_list_entry(&mut nodes, &mut count, &mut current);
    let truncated = count >= MAX_ENTRIES;
    Ok((nodes, count, truncated))
}

fn seven_zip_list(path: &Path) -> Result<Vec<u8>, String> {
    for exe in ["7z", "7za", "7zz"] {
        if let Ok(output) = Command::new(exe).arg("l").arg("-slt").arg(path).output() {
            if output.status.success() {
                return Ok(output.stdout);
            }
        }
    }
    Err("未找到可用的 7z 工具".to_string())
}

/// 纯 Rust 压缩器：backhand 自带的 xz/zstd 会链接 C 库，这里用 lzma-rs / ruzstd。
struct PureCompressor;

static PURE: PureCompressor = PureCompressor;

impl CompressionAction for PureCompressor {
    type Error = BackhandError;
    type Compressor = Compressor;
    type FilesystemCompressor = FilesystemCompressor;
    type SuperBlock = SuperBlock;

    fn decompress(
        &self,
        bytes: &[u8],
        out: &mut Vec<u8>,
        compressor: Compressor,
    ) -> Result<(), BackhandError> {
        match compressor {
            Compressor::Zstd => {
                let mut decoder = ruzstd::decoding::StreamingDecoder::new(bytes)
                    .map_err(|e| BackhandError::CompressionInit(format!("zstd: {e}")))?;
                decoder
                    .read_to_end(out)
                    .map_err(|e| BackhandError::CompressionInit(format!("zstd: {e}")))?;
            }
            Compressor::Xz => {
                let mut input = bytes;
                lzma_rs::xz_decompress(&mut input, out)
                    .map_err(|e| BackhandError::CompressionInit(format!("xz: {e}")))?;
            }
            other => DefaultCompressor.decompress(bytes, out, other)?,
        }
        Ok(())
    }

    fn compress(
        &self,
        bytes: &[u8],
        fc: FilesystemCompressor,
        block_size: u32,
    ) -> Result<Vec<u8>, BackhandError> {
        DefaultCompressor.compress(bytes, fc, block_size)
    }

    fn compression_options(
        &self,
        superblock: &mut SuperBlock,
        kind: &Kind,
        fc: FilesystemCompressor,
    ) -> Result<Option<Vec<u8>>, BackhandError> {
        DefaultCompressor.compression_options(superblock, kind, fc)
    }
}

/// 校验 `off` 处是一个合法的 SquashFS v4 superblock。
fn valid_squashfs_at(f: &mut BufReader<std::fs::File>, off: u64, len: u64) -> bool {
    if off.saturating_add(96) > len || f.seek(SeekFrom::Start(off)).is_err() {
        return false;
    }
    let mut sb = [0u8; 96];
    if f.read_exact(&mut sb).is_err() || &sb[..4] != b"hsqs" {
        return false;
    }
    let u16le = |i: usize| u16::from_le_bytes([sb[i], sb[i + 1]]);
    let u32le = |i: usize| u32::from_le_bytes([sb[i], sb[i + 1], sb[i + 2], sb[i + 3]]);
    let u64le = |i: usize| u64::from_le_bytes([
        sb[i], sb[i + 1], sb[i + 2], sb[i + 3], sb[i + 4], sb[i + 5], sb[i + 6], sb[i + 7],
    ]);
    let block_size = u32le(12);
    let major = u16le(28);
    let bytes_used = u64le(40);
    major == 4
        && (4096..=(1 << 20)).contains(&block_size)
        && block_size.is_power_of_two()
        && bytes_used > 0
        && off.saturating_add(bytes_used) <= len
}

/// 定位 type-2 AppImage 内嵌 SquashFS 的偏移。
///
/// 不直接信任 `appimage-rs` 的 `offset()`：它按 `max(sht_end, last_section_end)` 算 ELF 大小，
/// 且把 `SHT_NOBITS`（不占文件空间的 `.bss` 类段）也计入，某些链接器产出的 runtime
/// 会因此把偏移推到 SquashFS 之后（如 Rebased.AppImage），导致 `hsqs` magic 校验失败。
/// 标准 type-2 AppImage 的 SquashFS 紧跟在 ELF section header 表末尾 `sht_end`，
/// 先按 ELF64/ELF32 头算出该值并校验 superblock，失败再退回库给的偏移。
fn squashfs_offset(path: &Path, fallback: u64) -> Result<u64, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut f = BufReader::new(file);
    let mut ehdr = [0u8; 64];
    f.read_exact(&mut ehdr).map_err(|e| e.to_string())?;
    if &ehdr[..4] != b"\x7fELF" {
        return Err("不是 ELF AppImage".into());
    }
    let le = ehdr[5] == 1;
    let u16at = |b: &[u8]| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) };
    let u32at = |b: &[u8]| if le {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    };
    let u64at = |b: &[u8]| if le {
        u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    } else {
        u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    };
    let sht_end = if ehdr[4] == 2 {
        let shoff = u64at(&ehdr[0x28..0x30]);
        let shentsize = u16at(&ehdr[0x3a..0x3c]) as u64;
        let shnum = u16at(&ehdr[0x3c..0x3e]) as u64;
        shoff.saturating_add(shentsize.saturating_mul(shnum))
    } else {
        let shoff = u32at(&ehdr[0x20..0x24]) as u64;
        let shentsize = u16at(&ehdr[0x2e..0x30]) as u64;
        let shnum = u16at(&ehdr[0x30..0x32]) as u64;
        shoff.saturating_add(shentsize.saturating_mul(shnum))
    };
    for cand in [sht_end, fallback] {
        if valid_squashfs_at(&mut f, cand, len) {
            return Ok(cand);
        }
    }
    Err("AppImage 中未找到合法的 SquashFS".into())
}

/// 以修正后的偏移打开 AppImage 内嵌 SquashFS，供目录树预览与包内图标提取共用。
pub(crate) fn open_appimage_squashfs(path: &Path) -> Result<FilesystemReader<'static>, String> {
    let fallback = appimage::AppImage::open(path).ok().map(|a| a.offset()).unwrap_or(0);
    let offset = squashfs_offset(path, fallback)?;
    let reader = BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?);
    FilesystemReader::from_reader_with_offset_and_kind(reader, offset, Kind::new_v4(&PURE))
        .map_err(|e| e.to_string())
}

/// AppImage 目录树：ELF runtime 后紧跟 SquashFS，从节点列表直接生成预览树。
fn read_appimage(path: &Path, cancel: &CancelToken) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let fs = open_appimage_squashfs(path)?;

    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;
    for node in fs.files() {
        if cancel.is_cancelled() {
            return Ok((nodes, count, truncated));
        }
        if count >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        let parts = path_parts(&node.fullpath);
        if parts.is_empty() {
            continue;
        }
        let (is_dir, size) = match &node.inner {
            InnerNode::Dir(_) => (true, 0),
            InnerNode::File(file) => (false, file.file_len() as u64),
            // 符号链接在目录树里按 0 字节文件显示即可。
            _ => (false, 0),
        };
        insert(&mut nodes, &parts, size, is_dir);
        if !is_dir {
            count += 1;
        }
    }
    Ok((nodes, count, truncated))
}

fn archive_parts(name: &str) -> Vec<String> {
    path_parts(Path::new(&name.replace('\\', "/")))
}

fn path_parts(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

fn insert(nodes: &mut Vec<ArchiveNode>, parts: &[String], size: u64, is_dir: bool) {
    let Some(name) = parts.first() else { return };
    let pos = nodes.iter().position(|n| n.name == *name);
    let idx = match pos {
        Some(i) => i,
        None => {
            nodes.push(ArchiveNode {
                name: name.clone(),
                is_dir,
                size: 0,
                children: Vec::new(),
            });
            nodes.len() - 1
        }
    };
    let node = &mut nodes[idx];
    if parts.len() == 1 {
        node.is_dir |= is_dir;
        if !is_dir {
            node.size = node.size.saturating_add(size);
        }
        return;
    }
    node.is_dir = true;
    insert(&mut node.children, &parts[1..], size, is_dir);
}

/// 后序汇总目录大小并排序：目录在前，同类按名称排。
fn finalize(nodes: &mut [ArchiveNode]) -> u64 {
    let mut total = 0u64;
    for node in nodes.iter_mut() {
        let child_sum = finalize(&mut node.children);
        if node.is_dir {
            node.size = child_sum;
        }
        total = total.saturating_add(node.size);
    }
    nodes.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    total
}

// ═══════════════════════ 解出条目到磁盘 ═══════════════════════

/// 解出请求：压缩包内的规范化路径 + 是否为目录。
pub type ExtractEntry = (String, bool);

/// 解出上下文：命中判断、目标根目录与取消检查点。
struct ExtractCtx<'a> {
    entries: &'a [ExtractEntry],
    dest: &'a Path,
    cancel: &'a CancelToken,
}

impl ExtractCtx<'_> {
    /// 条目是否命中：与选中项完全相等，或位于选中目录之下。
    fn matches(&self, norm: &str) -> bool {
        self.entries.iter().any(|(e, _)| {
            norm == e.as_str()
                || (norm.len() > e.len()
                    && norm.starts_with(e.as_str())
                    && norm.as_bytes()[e.len()] == b'/')
        })
    }
}

/// 目标路径：只拼普通段，绝对路径与 `..` 都被丢掉，解出不会逃出目标目录。
fn safe_join(dest: &Path, parts: &[String]) -> PathBuf {
    let mut p = dest.to_path_buf();
    for seg in parts {
        p.push(seg);
    }
    p
}

/// ZIP 系（`.zip` / `.apk` / `.jar` …）解出命中条目。
fn extract_zip(archive: &Path, ctx: &ExtractCtx) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        if ctx.cancel.is_cancelled() {
            return Ok(());
        }
        let mut item = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = decode_zip_name(item.name_raw());
        let parts = archive_parts(&name);
        if parts.is_empty() || !ctx.matches(&parts.join("/")) {
            continue;
        }
        let out = safe_join(ctx.dest, &parts);
        if item.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut f = std::fs::File::create(&out).map_err(|e| e.to_string())?;
            std::io::copy(&mut item, &mut f).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// TAR 系（含 `.deb` 内的 `data.tar`）解出命中条目。
fn extract_tar_from<R: Read>(reader: R, ctx: &ExtractCtx) -> Result<(), String> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries().map_err(|e| e.to_string())? {
        if ctx.cancel.is_cancelled() {
            return Ok(());
        }
        let mut entry = entry.map_err(|e| e.to_string())?;
        let raw = entry.path().map_err(|e| e.to_string())?.into_owned();
        let parts = path_parts(&raw);
        if parts.is_empty() || !ctx.matches(&parts.join("/")) {
            continue;
        }
        let out = safe_join(ctx.dest, &parts);
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut f = std::fs::File::create(&out).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut f).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn extract_tar(archive: &Path, gz: bool, ctx: &ExtractCtx) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    if gz {
        extract_tar_from(flate2::read::GzDecoder::new(file), ctx)
    } else {
        extract_tar_from(file, ctx)
    }
}

/// 7z / RAR：走系统 7z 命令解出指定成员。
///
/// 先用 `7z l -slt` 拿到原始成员名（树里的 key 是规范化路径，与原始名可能差 `./` 前缀），
/// 再按原名解出，7z 会保持包内相对路径。
fn extract_with_7z(
    archive: &Path,
    entries: &[ExtractEntry],
    dest: &Path,
) -> Result<(), String> {
    let listing = seven_zip_list(archive)?;
    let text = String::from_utf8_lossy(&listing);
    let mut members: Vec<String> = Vec::new();
    for (e, _) in entries {
        for line in text.lines() {
            let Some(value) = line.strip_prefix("Path = ") else {
                continue;
            };
            let raw = value.trim().replace('\\', "/");
            if archive_parts(&raw).join("/") == *e {
                members.push(raw);
                break;
            }
        }
    }
    if members.is_empty() {
        return Err("未在压缩包中找到选中的条目".to_string());
    }
    for exe in ["7z", "7za", "7zz"] {
        let ok = Command::new(exe)
            .arg("x")
            .arg("-y")
            .arg(format!("-o{}", dest.display()))
            .arg(archive)
            .args(&members)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Ok(());
        }
    }
    Err("未找到可用的 7z 工具".to_string())
}

/// 把压缩包内选中的条目解出到 `dest`，返回可作为复制源的顶层路径。
///
/// `entries` 是压缩包内的规范化路径（如 `usr/share/icons`）与是否为目录；目录会连同
/// 整个子树一起解出。解出保留包内相对路径，因此复制源的文件名就是条目自身的名字，
/// 粘贴到目标目录后得到的名字与在压缩包里看到的一致。
pub(crate) fn extract_to(
    archive: &Path,
    entries: &[ExtractEntry],
    dest: &Path,
    cancel: &CancelToken,
) -> Result<Vec<PathBuf>, String> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let name = archive
        .file_name()
        .unwrap_or_else(|| OsStr::new(""))
        .to_string_lossy()
        .to_lowercase();
    let zip_names = [".zip", ".apk", ".jar", ".aar", ".war", ".ear"];
    let ctx = ExtractCtx {
        entries,
        dest,
        cancel,
    };
    if zip_names.iter().any(|s| name.ends_with(s)) {
        extract_zip(archive, &ctx)?;
    } else if name.ends_with(".tar") {
        extract_tar(archive, false, &ctx)?;
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        extract_tar(archive, true, &ctx)?;
    } else if name.ends_with(".7z") || name.ends_with(".rar") {
        extract_with_7z(archive, entries, dest)?;
    } else if name.ends_with(".deb") {
        let data = deb_data_tar(archive)?;
        extract_tar_from(Cursor::new(data), &ctx)?;
    } else {
        return Err("暂不支持从该压缩包复制文件".to_string());
    }
    let mut out = Vec::new();
    for (e, is_dir) in entries {
        let parts = path_parts(Path::new(e));
        if parts.is_empty() {
            continue;
        }
        let p = safe_join(dest, &parts);
        if p.exists() {
            out.push(p);
        } else if *is_dir {
            // 包里没有显式目录条目（zip 常见）：补建目录，粘贴后仍是完整目录。
            std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
            out.push(p);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn build(path: &Path) -> ArchivePreview {
        build_with_cancel(path, &CancelToken::new())
    }

    #[test]
    fn decode_zip_name_falls_back_to_gbk() {
        // "中文" 的 GBK 字节，不是合法 UTF-8。运行时组装避免编译器的字面量检查警告。
        let gbk: Vec<u8> = [0xD6u8, 0xD0, 0xCE, 0xC4].into_iter().collect();
        assert!(std::str::from_utf8(&gbk).is_err(), "这段字节必须不是 UTF-8");
        assert_eq!(decode_zip_name(&gbk), "中文");
        // 合法 UTF-8 仍按 UTF-8 解，不能被 GBK 误读。
        assert_eq!(decode_zip_name("abc.txt".as_bytes()), "abc.txt");
        assert_eq!(decode_zip_name("中文.txt".as_bytes()), "中文.txt");
    }

    #[test]
    fn gbk_decoded_zip_name_builds_tree_parts() {
        // cert_prod/中文目录/文件.txt 的 GBK 字节，UTF-8 解不了。
        let mut raw: Vec<u8> = b"cert_prod/".to_vec();
        raw.extend_from_slice(&[0xD6, 0xD0, 0xCE, 0xC4]); // 中文目录
        raw.push(b'/');
        raw.extend_from_slice(&[0xCE, 0xC4, 0xBC, 0xFE]); // 文件名「文件」
        raw.extend_from_slice(b".txt");
        let name = decode_zip_name(&raw);
        assert_eq!(name, "cert_prod/中文/文件.txt");
        assert_eq!(
            archive_parts(&name),
            vec!["cert_prod", "中文", "文件.txt"]
        );
    }

    #[test]
    fn cancelled_build_returns_empty_preview() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("filemgr-archive-cancel-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sample.zip");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("a.txt", opts).unwrap();
            zip.write_all(b"hello").unwrap();
            zip.finish().unwrap();
        }
        let token = CancelToken::new();
        token.cancel();
        let preview = build_with_cancel(&path, &token);
        assert!(preview.nodes.is_empty());
        assert_eq!(preview.count, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_to_writes_only_selected_entries() {
        use std::io::Write;

        let dir = std::env::temp_dir().join(format!("filemgr-archive-extract-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.zip");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("usr/bin/app", opts).unwrap();
            zip.write_all(b"ELF").unwrap();
            zip.start_file("usr/share/icons/hicolor/app.png", opts).unwrap();
            zip.write_all(b"PNG").unwrap();
            zip.start_file("etc/app.conf", opts).unwrap();
            zip.write_all(b"key=1").unwrap();
            zip.finish().unwrap();
        }

        let out = dir.join("staging");
        let entries = vec![
            ("usr/share/icons".to_string(), true),
            ("usr/bin/app".to_string(), false),
        ];
        let got = extract_to(&path, &entries, &out, &CancelToken::new()).unwrap();

        assert_eq!(got.len(), 2, "两个选中项都应解出：{got:?}");
        assert_eq!(
            std::fs::read(out.join("usr/bin/app")).unwrap(),
            b"ELF"
        );
        assert_eq!(
            std::fs::read(out.join("usr/share/icons/hicolor/app.png")).unwrap(),
            b"PNG"
        );
        // zip 里没有显式目录条目，选中的目录要补建出来。
        assert!(out.join("usr/share/icons").is_dir());
        // 没选中的条目不该被解出来。
        assert!(!out.join("etc").exists(), "未选中的条目不应解出");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deb_preview_reads_data_tar_gz() {
        use std::io::Write;

        // 合成一个最小 .deb：ar 头 + debian-binary + data.tar.gz（内含两个文件）。
        let dir = std::env::temp_dir().join(format!("filemgr-deb-preview-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sample.deb");

        let mut tar_data = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_data);
            for (name, content) in [("usr/bin/app", &b"ELF"[..]), ("etc/app.conf", &b"key=1"[..])] {
                let mut header = tar::Header::new_gnu();
                header.set_size(content.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, name, &content[..]).unwrap();
            }
            builder.finish().unwrap();
        }
        let mut gz = Vec::new();
        {
            let mut encoder = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
            encoder.write_all(&tar_data).unwrap();
            encoder.finish().unwrap();
        }

        fn ar_member(name: &str, data: &[u8], out: &mut Vec<u8>) {
            let mut header = [b' '; 60];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[16..28].copy_from_slice(b"0           ");
            header[28..34].copy_from_slice(b"0     ");
            header[34..40].copy_from_slice(b"0     ");
            header[40..48].copy_from_slice(b"100644  ");
            let size = format!("{:<10}", data.len());
            header[48..58].copy_from_slice(size.as_bytes());
            header[58..60].copy_from_slice(b"`\n");
            out.extend_from_slice(&header);
            out.extend_from_slice(data);
            if data.len() % 2 == 1 {
                out.push(b'\n');
            }
        }

        let mut deb = b"!<arch>\n".to_vec();
        ar_member("debian-binary/", b"2.0\n", &mut deb);
        ar_member("data.tar.gz/", &gz, &mut deb);
        std::fs::write(&path, &deb).unwrap();

        let preview = build_with_cancel(&path, &CancelToken::new());
        assert!(preview.error.is_none(), "{:?}", preview.error);
        assert_eq!(preview.count, 2);
        assert_eq!(preview.total, 8); // "ELF"(3) + "key=1"(5)
        let names: Vec<&str> = preview.nodes.iter().map(|n| n.name.as_str()).collect();
        assert!(names.contains(&"usr") && names.contains(&"etc"), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn supported_extensions_match_archive_glyph() {
        // 预览面板按 Glyph::Archive 显示「正在解析压缩包…」，这些扩展名必须都能拿到回执。
        for ext in ["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "cab", "apk", "jar"] {
            assert_eq!(
                crate::fs::entry::glyph_of(ext, false),
                crate::fs::entry::Glyph::Archive,
                "{ext} 应判为压缩包"
            );
            assert!(
                supported(&std::path::PathBuf::from(format!("sample.{ext}"))),
                "{ext} 必须被预览 Provider 接管，否则会永远停在解析中"
            );
        }
        // deb 有独立字形，但仍走同一套压缩包目录预览。
        assert_eq!(
            crate::fs::entry::glyph_of("deb", false),
            crate::fs::entry::Glyph::Deb
        );
        assert!(supported(&std::path::PathBuf::from("sample.deb")));
    }

    #[test]
    fn oversized_archive_skips_entries() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-archive-big-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("oversized.zip");
        // 稀疏文件：metadata 报超限，但不真的占 512MB 磁盘。
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_PREVIEW_BYTES + 1).unwrap();
        drop(file);

        let preview = build(&path);
        assert!(preview.error.is_some(), "大压缩包应回提示而不是枚举条目");
        assert!(preview.nodes.is_empty());
        assert_eq!(preview.count, 0);

        // 恰好 512 MB 也要跳过：`human_size` 会把它显示成「512 MB」。
        let exact = dir.join("exact.zip");
        let file = std::fs::File::create(&exact).unwrap();
        file.set_len(MAX_PREVIEW_BYTES).unwrap();
        drop(file);
        assert!(
            build(&exact).error.is_some(),
            "达到阈值的压缩包必须回提示，不能卡在解析中"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn build_reads_zip_entries_and_sizes() {
        let dir = std::env::temp_dir().join(format!("filemgr-archive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.zip");
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer.start_file("doc/a.txt", opts).unwrap();
        writer.write_all(b"0123456789").unwrap();
        writer.start_file("readme.txt", opts).unwrap();
        writer.write_all(b"abc").unwrap();
        let cursor = writer.finish().unwrap();
        std::fs::write(&path, cursor.into_inner()).unwrap();

        for ext in ["zip", "apk", "jar"] {
            let named = dir.join(format!("sample.{ext}"));
            if named != path {
                std::fs::copy(&path, &named).unwrap();
            }
            let preview = build(&named);
            assert!(preview.error.is_none(), "{ext}: {:?}", preview.error);
            assert_eq!(preview.total, 13, "{ext}");
            assert_eq!(preview.count, 2, "{ext}");
            assert_eq!(preview.nodes[0].name, "doc", "{ext}");
            assert_eq!(preview.nodes[0].size, 10, "{ext}");
            assert_eq!(preview.nodes[1].name, "readme.txt", "{ext}");
            assert_eq!(preview.nodes[1].size, 3, "{ext}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn insert_and_finalize_computes_nested_dir_sizes() {
        let mut nodes = Vec::new();
        insert(&mut nodes, &["doc".into(), "a.txt".into()], 10, false);
        insert(&mut nodes, &["doc".into(), "sub".into(), "b.txt".into()], 5, false);
        insert(&mut nodes, &["readme.txt".into()], 3, false);
        let total = finalize(&mut nodes);
        assert_eq!(total, 18);
        assert_eq!(nodes[0].name, "doc");
        assert_eq!(nodes[0].size, 15);
        assert_eq!(nodes[0].children[0].name, "sub");
        assert_eq!(nodes[0].children[0].size, 5);
        assert_eq!(nodes[1].name, "readme.txt");
        assert_eq!(nodes[1].size, 3);
    }

    #[test]
    fn appimage_with_nobits_section_finds_squashfs() {
        // 回归：ELF 含 SHT_NOBITS 段时，appimage-rs 的 offset() 会越过 SquashFS；
        // 存在 /opt/Rebased.AppImage 时验证 squashfs_offset 能修正偏移并解出目录树。
        let path = std::path::Path::new("/opt/Rebased.AppImage");
        if !path.exists() {
            return;
        }
        let app = appimage::AppImage::open(path).unwrap();
        let offset = squashfs_offset(path, app.offset()).unwrap();
        assert_ne!(offset, app.offset(), "应修正 appimage-rs 越过的偏移");
        let (nodes, count, _) = read_appimage(path, &CancelToken::new()).unwrap();
        assert!(count > 0 && !nodes.is_empty(), "应解出 SquashFS 目录树");
    }
}
