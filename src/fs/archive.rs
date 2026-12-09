//! 压缩包预览：枚举 ZIP/TAR/7z/RAR 的条目，生成带累计大小的目录树。
//!
//! 由 `fs::preview::ArchiveProvider` 在后台线程调用 `build()`，
//! 结果只用于预览面板，不改变 MVI 模型。

use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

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
/// 达到 100 MB 的压缩包不做目录预览：枚举巨型包的条目会长时间占着后台线程。
/// 用十进制 100 MB 而非 100 MiB：`human_size` 会把 99.6 MiB 四舍五入显示成「100 MB」，
/// 按 MiB 判会让用户看着「100 MB」的文件仍然卡在解析中。
const MAX_PREVIEW_BYTES: u64 = 100 * 1000 * 1000;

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
        ".gz", ".bz2", ".xz", ".zst", ".cab",
    ];
    names.iter().any(|s| name.ends_with(s))
}

pub(crate) fn build(path: &Path) -> ArchivePreview {
    let empty = || ArchivePreview {
        path: path.to_path_buf(),
        nodes: Vec::new(),
        total: 0,
        count: 0,
        truncated: false,
        error: None,
    };
    // 超限只回词典 key，译文由主线程绘制时取（后台不碰 i18n）。
    if std::fs::metadata(path).is_ok_and(|m| m.len() >= MAX_PREVIEW_BYTES) {
        let mut preview = empty();
        preview.error = Some("压缩包超过 100MB，未预览内容".into());
        return preview;
    }
    let name = path
        .file_name()
        .unwrap_or_else(|| OsStr::new(""))
        .to_string_lossy()
        .to_lowercase();
    // APK / JAR / AAR / WAR / EAR 本质都是 ZIP，只是扩展名不同。
    let zip_names = [".zip", ".apk", ".jar", ".aar", ".war", ".ear"];
    let parsed = if zip_names.iter().any(|s| name.ends_with(s)) {
        read_zip(path)
    } else if name.ends_with(".tar") {
        read_tar(path, false)
    } else if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        read_tar(path, true)
    } else if name.ends_with(".7z") {
        read_7z(path)
    } else if name.ends_with(".rar") {
        read_rar(path)
    } else {
        // 返回词典 key，译文放到主线程绘制时再取；后台线程不碰全局语言状态。
        Err("暂不支持该压缩包预览".to_string())
    };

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

fn read_zip(path: &Path) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;
    for i in 0..archive.len() {
        if count >= MAX_ENTRIES {
            truncated = true;
            break;
        }
        let item = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(name) = item.enclosed_name() else { continue };
        let parts = path_parts(&name);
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

fn read_tar(path: &Path, gz: bool) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;
    if gz {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
        for entry in archive.entries().map_err(|e| e.to_string())? {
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
    } else {
        let mut archive = tar::Archive::new(file);
        for entry in archive.entries().map_err(|e| e.to_string())? {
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
    }
    Ok((nodes, count, truncated))
}

fn read_7z(path: &Path) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let archive = sevenz_rust::Archive::open(path).map_err(|e| e.to_string())?;
    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;
    for file in &archive.files {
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
fn read_rar(path: &Path) -> Result<(Vec<ArchiveNode>, usize, bool), String> {
    let output = seven_zip_list(path)?;
    let text = String::from_utf8_lossy(&output);
    let mut nodes = Vec::new();
    let mut count = 0usize;
    let mut current: Option<ListEntry> = None;
    for line in text.lines() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    #[test]
    fn supported_extensions_match_archive_glyph() {
        // 预览面板按 Glyph::Archive 显示「正在解析压缩包…」，这些扩展名必须都能拿到回执。
        for ext in [
            "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "cab", "apk", "jar",
        ] {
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
    }

    #[test]
    fn oversized_archive_skips_entries() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-archive-big-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("oversized.zip");
        // 稀疏文件：metadata 报超限，但不真的占 100MB 磁盘。
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_PREVIEW_BYTES + 1).unwrap();
        drop(file);

        let preview = build(&path);
        assert!(preview.error.is_some(), "大压缩包应回提示而不是枚举条目");
        assert!(preview.nodes.is_empty());
        assert_eq!(preview.count, 0);

        // 恰好 100 MB 也要跳过：`human_size` 会把它显示成「100 MB」。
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
}
