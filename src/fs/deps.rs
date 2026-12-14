//! 可执行文件依赖预览：ELF 读 `DT_NEEDED`，PE 读导入表 DLL。
//!
//! 纯解析，不调用 `ldd` / `objdump` / `dumpbin`，也不加载目标文件；跨平台可用。

use std::io::Read;
use std::path::Path;

use object::{Object, ObjectSection};
use pelite::pe32::Pe as Pe32;
use pelite::pe64::Pe as Pe64;

#[derive(Default)]
struct ElfDeps {
    needed: Vec<String>,
    rpath: Vec<String>,
}

/// 这类文件是否值得尝试依赖预览。
pub(crate) fn supported(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    if matches!(ext.as_str(), "exe" | "dll" | "so" | "dylib" | "elf") {
        return true;
    }
    let mut magic = [0u8; 2];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok_and(|_| magic == [0x7F, b'E'] || magic == *b"MZ")
}

fn elf_string(strings: &[u8], offset: u64) -> Option<String> {
    let start = usize::try_from(offset).ok()?;
    let rest = strings.get(start..)?;
    let end = rest.iter().position(|b| *b == 0)?;
    Some(String::from_utf8_lossy(&rest[..end]).into_owned())
}

fn elf_dynamic(dynamic: &[u8], strings: &[u8], is_64: bool, little: bool) -> ElfDeps {
    let entry = if is_64 { 16 } else { 8 };
    let mut out = ElfDeps::default();
    for chunk in dynamic.chunks_exact(entry) {
        let (tag, value) = if is_64 {
            let tag = if little {
                u64::from_le_bytes(chunk[..8].try_into().unwrap())
            } else {
                u64::from_be_bytes(chunk[..8].try_into().unwrap())
            };
            let value = if little {
                u64::from_le_bytes(chunk[8..16].try_into().unwrap())
            } else {
                u64::from_be_bytes(chunk[8..16].try_into().unwrap())
            };
            (tag, value)
        } else {
            let tag = if little {
                u32::from_le_bytes(chunk[..4].try_into().unwrap()) as u64
            } else {
                u32::from_be_bytes(chunk[..4].try_into().unwrap()) as u64
            };
            let value = if little {
                u32::from_le_bytes(chunk[4..8].try_into().unwrap()) as u64
            } else {
                u32::from_be_bytes(chunk[4..8].try_into().unwrap()) as u64
            };
            (tag, value)
        };
        match tag {
            1 => {
                // DT_NEEDED
                if let Some(name) = elf_string(strings, value) {
                    out.needed.push(name);
                }
            }
            15 | 29 => {
                // DT_RPATH / DT_RUNPATH
                if let Some(path) = elf_string(strings, value) {
                    out.rpath.push(path);
                }
            }
            _ => {}
        }
    }
    out
}

fn elf_preview(data: &[u8]) -> Result<String, String> {
    let file = object::File::parse(data).map_err(|e| e.to_string())?;
    let dynamic = file
        .section_by_name(".dynamic")
        .ok_or_else(|| "ELF 没有 .dynamic 段".to_string())?
        .data()
        .map_err(|e| e.to_string())?;
    let strings = file
        .section_by_name(".dynstr")
        .ok_or_else(|| "ELF 没有 .dynstr 段".to_string())?
        .data()
        .map_err(|e| e.to_string())?;
    let deps = elf_dynamic(
        dynamic,
        strings,
        file.is_64(),
        file.endianness() == object::Endianness::Little,
    );
    let mut out = String::from("Dynamic dependencies (ELF)\n\nNEEDED:\n");
    if deps.needed.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for name in deps.needed {
            out.push_str("  ");
            out.push_str(&name);
            out.push('\n');
        }
    }
    if !deps.rpath.is_empty() {
        out.push_str("\nRPATH/RUNPATH:\n");
        for path in deps.rpath {
            out.push_str("  ");
            out.push_str(&path);
            out.push('\n');
        }
    }
    Ok(out)
}

fn pe_dlls_32(data: &[u8]) -> Option<Vec<String>> {
    let pe = pelite::pe32::PeFile::from_bytes(&data).ok()?;
    let imports = pe.imports().ok()?;
    Some(
        imports
            .into_iter()
            .filter_map(|desc| desc.dll_name().ok()?.to_str().ok().map(str::to_owned))
            .collect(),
    )
}

fn pe_dlls_64(data: &[u8]) -> Option<Vec<String>> {
    let pe = pelite::pe64::PeFile::from_bytes(&data).ok()?;
    let imports = pe.imports().ok()?;
    Some(
        imports
            .into_iter()
            .filter_map(|desc| desc.dll_name().ok()?.to_str().ok().map(str::to_owned))
            .collect(),
    )
}

fn pe_preview(data: &[u8]) -> Result<String, String> {
    let dlls = pe_dlls_64(data)
        .or_else(|| pe_dlls_32(data))
        .ok_or_else(|| "无法解析 PE 导入表".to_string())?;
    let mut out = String::from("Imported DLLs (PE)\n\n");
    if dlls.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for name in dlls {
            out.push_str("  ");
            out.push_str(&name);
            out.push('\n');
        }
    }
    Ok(out)
}

/// 生成依赖预览文本。失败返回词典 key 风格的错误串，由 UI 层负责显示。
pub(crate) fn preview(path: &Path) -> Result<String, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    if data.starts_with(b"\x7FELF") {
        elf_preview(&data)
    } else if data.starts_with(b"MZ") {
        pe_preview(&data)
    } else {
        Err("不是可执行的 ELF/PE 文件".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elf_dynamic_reads_needed_and_rpath() {
        let strings = b"libm.so.6\0/opt/lib\0";
        let mut dynamic = Vec::new();
        dynamic.extend_from_slice(&1u64.to_le_bytes()); // DT_NEEDED
        dynamic.extend_from_slice(&0u64.to_le_bytes());
        dynamic.extend_from_slice(&15u64.to_le_bytes()); // DT_RPATH
        dynamic.extend_from_slice(&10u64.to_le_bytes());
        let deps = elf_dynamic(&dynamic, strings, true, true);
        assert_eq!(deps.needed, ["libm.so.6"]);
        assert_eq!(deps.rpath, ["/opt/lib"]);
    }
}
