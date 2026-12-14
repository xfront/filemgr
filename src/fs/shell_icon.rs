//! 跨平台文件图标提取：PE（`.exe` / `.dll`）统一用 `pelite` 读内嵌图标。
//!
//! 公共层只做三件事：路径/链接解析、按路径缓存、`image_cache` 提交与 token 翻转。
//! 缓存分两级：进程内 `PATH_CACHE`/`LINK_CACHE` 存 `image_id`；系统临时目录里的
//! 磁盘缓存存解码后的 RGBA，跨进程复用，避免每次启动重复 mmap/解析/解码大 exe。
//! 各平台只实现 `platform_rgba()`：Windows 非 PE 目标用 Shell，Unix 用 freedesktop / `.app` 资源。
//! 列表/预览组合期拿 `(image_id, token)`，绘制时优先 `b.image(...)`，失败回退矢量字形。
//!
//! 首次提取走后台线程：组合期只登记占位 `Icon{id, token:0}` 就返回，不阻塞目录打开；
//! 后台线程读磁盘缓存 / mmap 解析 / 解 PNG，完成后 `submit_decoded`。框架的
//! `Kernel::frame` 每帧 `consume_decoded()` → `schedule_all_scopes()` 触发重组，
//! `ready()` 见 `has(id)` 翻转 token，DrawCmd 指纹变化后重绘出真实图标。

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use rustmp::runtime::runtime::image_cache;

use super::spawn_bg;

/// 新 runtime 不暴露 `has(id)` / `dimensions(id)`：本地记录已提交 image id 的像素尺寸，
/// 供组合期翻转 token、按原始宽高 contain 绘制，并让帧泵检测异步解码完成。
static READY: LazyLock<Mutex<std::collections::HashMap<u64, (u32, u32)>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// 已解码图标准备就绪；返回其原始像素尺寸，供 contain 缩放避免拉伸非方形图标。
pub fn dimensions(id: u64) -> Option<(u32, u32)> {
    READY.lock().ok()?.get(&id).copied()
}

/// 就绪图标计数；帧泵据此判断是否有后台解码完成，需要触发一次重组换上真实图标。
pub fn ready_epoch() -> u64 {
    READY.lock().map(|r| r.len() as u64).unwrap_or(0)
}

#[derive(Clone, Copy)]
struct Icon {
    id: u64,
    token: u64,
}

/// 解码就绪后翻转 token 并返回稳定副本。token 进 DrawCmd 指纹，
/// 否则保留模式缓存会一直复用「纹理尚未上传」的首帧。
fn ready(icon: &mut Option<Icon>) -> Option<(u64, u64)> {
    let slot = icon.as_mut()?;
    let ready = READY.lock().map(|r| r.contains_key(&slot.id)).unwrap_or(false);
    if ready && slot.token == 0 {
        slot.token = 1;
    }
    Some((slot.id, slot.token))
}

/// 按路径缓存图标；`keep_failures` 决定解析失败是否也占位。
struct IconCache {
    map: Arc<Mutex<HashMap<PathBuf, Option<Icon>>>>,
    /// 正在后台提取的路径，避免同一文件在首次组合里重复派发任务。
    in_flight: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
}

impl IconCache {
    fn new() -> Self {
        Self {
            map: Arc::new(Mutex::new(HashMap::new())),
            in_flight: Arc::new(Mutex::new(std::collections::HashSet::new())),
        }
    }

    /// 同步取图标：命中直接 `ready`；未命中同步 `produce`（供链接解析这类轻量任务）。
    fn cached(
        &self,
        key: &Path,
        keep_failures: bool,
        produce: impl FnOnce() -> Option<Icon>,
    ) -> Option<(u64, u64)> {
        if let Ok(mut map) = self.map.lock() {
            if let Some(slot) = map.get_mut(key) {
                return ready(slot);
            }
        }
        let mut icon = produce();
        let result = ready(&mut icon);
        if let Ok(mut map) = self.map.lock() {
            if icon.is_some() || keep_failures {
                map.insert(key.to_path_buf(), icon);
            }
        }
        result
    }

    /// 异步取图标：组合期只登记占位 `Icon{id, token:0}` 立即返回，不阻塞目录打开。
    /// `extract` 在阻塞池执行（读盘缓存 / mmap 解析 / 解 PNG），完成后主线程回投
    /// `submit_decoded`；下一帧 `consume_decoded` 触发重组，`ready()` 翻转 token。
    fn cached_async(
        &self,
        key: &Path,
        keep_failures: bool,
        extract: impl FnOnce() -> Option<(Vec<u8>, u32, u32)> + Send + 'static,
    ) -> Option<(u64, u64)> {
        if let Ok(mut map) = self.map.lock() {
            if let Some(slot) = map.get_mut(key) {
                return ready(slot);
            }
        }
        let path = key.to_path_buf();
        {
            let mut inflight = self.in_flight.lock().ok()?;
            if !inflight.insert(path.clone()) {
                // 已在后台提取：复用刚登记的占位 id，解码后一起翻转。
                if let Ok(mut map) = self.map.lock() {
                    if let Some(slot) = map.get_mut(key) {
                        return ready(slot);
                    }
                }
            }
        }
        let id = image_cache::nextImageId();
        let placeholder = Icon { id, token: 0 };
        if let Ok(mut map) = self.map.lock() {
            map.insert(path.clone(), Some(placeholder));
        }
        let map = Arc::clone(&self.map);
        let inflight = Arc::clone(&self.in_flight);
        let done_key = path.clone();
        spawn_bg(
            extract,
            move |rgba| {
                if let Some((px, w, h)) = rgba {
                    let _ = READY.lock().map(|mut r| r.insert(id, (w, h)));
                    image_cache::submitDecoded(id, px, w, h);
                } else if !keep_failures {
                    // Windows Shell 偶发失败：清掉占位，下次重组重试。
                    if let Ok(mut map) = map.lock() {
                        map.remove(&done_key);
                    }
                }
                if let Ok(mut inflight) = inflight.lock() {
                    inflight.remove(&done_key);
                }
            },
        );
        Some((id, 0))
    }
}

static PATH_CACHE: LazyLock<IconCache> = LazyLock::new(IconCache::new);
static LINK_CACHE: LazyLock<IconCache> = LazyLock::new(IconCache::new);

/// Unix 的图标主题搜索失败是确定的，缓存空结果避免每次重组重复扫盘；
/// Windows 的 Shell 偶尔未就绪，失败要留待下一次重组重试。
const CACHE_FAILURES: bool = cfg!(unix);

// ═══════════════════════ 临时目录磁盘图标缓存 ═══════════════════════

/// 缓存目录：系统临时目录隔离出应用自有子目录，失败（无权限/满盘）时静默降级到不缓存。
fn icon_cache_dir() -> PathBuf {
    std::env::temp_dir().join("filemgr-icon-cache")
}

/// 文件指纹：修改时间（秒+纳秒）与长度。路径相同但内容被替换时据此让缓存失效。
fn icon_fingerprint(path: &Path) -> Option<(u64, u32, u64)> {
    let md = std::fs::metadata(path).ok()?;
    let modified = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((modified.as_secs(), modified.subsec_nanos(), md.len()))
}

/// 缓存键：路径字节的哈希。平台路径大小写语义交给调用者（Windows 已统一小写判断扩展名）。
fn cache_path_in(dir: &Path, path: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    dir.join(format!("{:016x}.rgba", hasher.finish()))
}

const CACHE_MAGIC: &[u8; 8] = b"FMIcon01";
const CACHE_HEAD: usize = 8 + 8 + 4 + 8 + 4 + 4;

/// 读缓存：头部 `magic(8) + secs(u64) + nanos(u32) + len(u64) + w(u32) + h(u32)`，
/// 随后是 RGBA8 像素。指纹不符或格式损坏一律视为未命中。
fn read_cached_rgba_in(dir: &Path, path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let fp = icon_fingerprint(path)?;
    let bytes = std::fs::read(cache_path_in(dir, path)).ok()?;
    if bytes.len() < CACHE_HEAD || &bytes[..8] != CACHE_MAGIC {
        return None;
    }
    let u64_at = |off: usize| {
        bytes[off..off + 8]
            .try_into()
            .ok()
            .map(u64::from_le_bytes)
    };
    let u32_at = |off: usize| {
        bytes[off..off + 4]
            .try_into()
            .ok()
            .map(u32::from_le_bytes)
    };
    if (u64_at(8)?, u32_at(16)?, u64_at(20)?) != fp {
        return None;
    }
    let w = u32_at(28)?;
    let h = u32_at(32)?;
    let need = (w as u64).checked_mul(h as u64)?.checked_mul(4)?;
    if need != (bytes.len() - CACHE_HEAD) as u64 {
        return None;
    }
    Some((bytes[CACHE_HEAD..].to_vec(), w, h))
}

/// 写缓存：先写同目录临时文件再原子重命名，避免并发读到半截文件。
fn write_cached_rgba_in(dir: &Path, path: &Path, px: &[u8], w: u32, h: u32) {
    let Some(fp) = icon_fingerprint(path) else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut bytes = Vec::with_capacity(CACHE_HEAD + px.len());
    bytes.extend_from_slice(CACHE_MAGIC);
    bytes.extend_from_slice(&fp.0.to_le_bytes());
    bytes.extend_from_slice(&fp.1.to_le_bytes());
    bytes.extend_from_slice(&fp.2.to_le_bytes());
    bytes.extend_from_slice(&w.to_le_bytes());
    bytes.extend_from_slice(&h.to_le_bytes());
    bytes.extend_from_slice(px);
    let target = cache_path_in(dir, path);
    let tmp = dir.join(format!(
        "{}.{}.tmp",
        target.file_stem().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    if std::fs::write(&tmp, &bytes).is_err() {
        return;
    }
    // Windows 上 rename 到已存在文件会失败，先删旧目标。
    #[cfg(windows)]
    let _ = std::fs::remove_file(&target);
    let _ = std::fs::rename(&tmp, &target);
}

fn read_cached_rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    read_cached_rgba_in(&icon_cache_dir(), path)
}

fn write_cached_rgba(path: &Path, px: &[u8], w: u32, h: u32) {
    write_cached_rgba_in(&icon_cache_dir(), path, px, w, h)
}

/// PE 可执行文件：各平台统一用 `pelite` 读取，不走系统 Shell。
fn is_pe_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase()
            .as_str(),
        "exe" | "dll" | "mun"
    )
}

/// AppImage：各平台统一从 `.DirIcon` 读取，不走系统主题查找。
fn is_appimage_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("appimage"))
}

/// MSI：用项目自带的安装器图标，不走系统/主题查找（各平台显示一致）。
fn is_msi_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("msi"))
}

/// Debian 包：从包内 desktop 文件指向的图标提取，不走系统主题查找。
fn is_deb_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("deb"))
}

/// 内嵌的 Windows Installer 图标，首次使用时解码一次，之后共享 RGBA。
static MSI_ICON: LazyLock<Option<(Vec<u8>, u32, u32)>> = LazyLock::new(|| {
    let img = image::load_from_memory_with_format(
        include_bytes!("../../assets/msi_icon.png"),
        image::ImageFormat::Png,
    )
    .ok()?
    .to_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
});

/// 快捷方式目标：Windows 优先解析 `.lnk` 结构，其它平台直接读 symlink；
/// 相对目标按快捷方式所在目录还原。
fn link_target(shortcut: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let parsed = std::fs::read(shortcut)
        .ok()
        .and_then(|data| crate::fs::entry::parse_lnk_target(&data, shortcut));
    #[cfg(not(windows))]
    let parsed = None;

    let target = parsed.or_else(|| std::fs::read_link(shortcut).ok())?;
    if target.is_relative() {
        if let Some(parent) = shortcut.parent() {
            return Some(parent.join(target));
        }
    }
    Some(target)
}

#[cfg(windows)]
use windows_impl::platform_rgba;
#[cfg(unix)]
use unix_impl::platform_rgba;

/// 取任意路径的真实图标。命中内存缓存直接返回；未命中登记占位并派后台线程，
/// 组合期不阻塞。后台读临时目录磁盘缓存，未命中才真正解析并回写；
/// PE 文件走 `pelite`，其余交给平台实现。
pub fn icon_for_path(target: &Path) -> Option<(u64, u64)> {
    // 大 deb 不做包内图标提取：解包耗时且容易失败，占位的 token 永远翻转不了
    // 会留下空白图标。返回 None 让列表/预览回退默认矢量字形（红色 DEB 图标）。
    if is_deb_path(target) && crate::fs::archive::is_oversized_icon(target) {
        return None;
    }
    let owned = target.to_path_buf();
    PATH_CACHE.cached_async(target, CACHE_FAILURES, move || {
        let target = owned.as_path();
        // MSI 用项目自带图标，各平台一致，不走磁盘缓存也不查系统主题。
        if is_msi_path(target) {
            return MSI_ICON.as_ref().map(|(px, w, h)| (px.clone(), *w, *h));
        }
        read_cached_rgba(target).or_else(|| {
            let fresh = if is_pe_path(target) {
                crate::fs::pe_icon::rgba(target)
            } else if is_appimage_path(target) {
                crate::fs::appimage_icon::rgba(target)
            } else if is_deb_path(target) {
                crate::fs::deb_icon::rgba(target).or_else(|| platform_rgba(target))
            } else {
                platform_rgba(target)
            };
            if let Some((px, w, h)) = &fresh {
                write_cached_rgba(target, px, *w, *h);
            }
            fresh
        })
    })
}

/// 链接先解析目标，再复用 `icon_for_path` 的路径缓存。链接解析很轻，同步完成即可。
pub fn icon_for_shortcut(shortcut: &Path) -> Option<(u64, u64)> {
    LINK_CACHE.cached(shortcut, CACHE_FAILURES, || {
        let target = link_target(shortcut)?;
        icon_for_path(&target).map(|(id, token)| Icon { id, token })
    })
}

// ═══════════════════════ 平台实现 ═══════════════════════

#[cfg(windows)]
mod windows_impl {
    use std::ffi::c_void;
    use std::path::Path;

    use windows_sys::Win32::Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, HDC, HGDIOBJ, SelectObject,
    };
    use windows_sys::Win32::UI::Shell::{
        SHGFI_ICON, SHGFI_LARGEICON, SHFILEINFOW, SHGetFileInfoW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DI_NORMAL, DestroyIcon, DrawIconEx, HICON,
    };

    /// `SHGFI_LARGEICON` 对应的系统大图标尺寸。
    const ICON_SIZE: u32 = 32;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 把 HICON 画进 32bpp 顶向下 DIB 再读 RGBA；不要直接读图标内部位图（拿不到 alpha）。
    unsafe fn extract_rgba(hicon: HICON, size: u32) -> Option<(Vec<u8>, u32, u32)> {
        let hdc: HDC = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if hdc.is_null() {
            return None;
        }
        let mut bi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbm = unsafe {
            CreateDIBSection(
                hdc,
                &bi,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            )
        };
        if hbm.is_null() || bits.is_null() {
            if !hbm.is_null() {
                unsafe { DeleteObject(hbm) };
            }
            unsafe { DeleteDC(hdc) };
            return None;
        }

        let old: HGDIOBJ = unsafe { SelectObject(hdc, hbm) };
        unsafe { std::ptr::write_bytes(bits, 0, (size as usize) * (size as usize) * 4) };
        let ok = unsafe {
            DrawIconEx(
                hdc,
                0,
                0,
                hicon,
                size as i32,
                size as i32,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            )
        };
        if !old.is_null() {
            unsafe { SelectObject(hdc, old) };
        }

        let rgba = if ok != 0 {
            let len = (size as usize) * (size as usize) * 4;
            let mut px = unsafe { std::slice::from_raw_parts(bits as *const u8, len) }.to_vec();
            for c in px.chunks_exact_mut(4) {
                c.swap(0, 2);
            }
            Some((px, size, size))
        } else {
            None
        };
        unsafe { DeleteObject(hbm) };
        unsafe { DeleteDC(hdc) };
        rgba
    }

    pub(crate) fn platform_rgba(target: &Path) -> Option<(Vec<u8>, u32, u32)> {
        let wpath = wide(&target.to_string_lossy());
        let mut shfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let got = unsafe {
            SHGetFileInfoW(
                wpath.as_ptr(),
                0,
                &mut shfi,
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_ICON | SHGFI_LARGEICON,
            )
        };
        let rgba = if got != 0 && !shfi.hIcon.is_null() {
            unsafe { extract_rgba(shfi.hIcon, ICON_SIZE) }
        } else {
            None
        };
        if !shfi.hIcon.is_null() {
            unsafe { DestroyIcon(shfi.hIcon) };
        }
        rgba
    }
}

#[cfg(unix)]
mod unix_impl {
    use std::io::Read;
    use std::path::{Path, PathBuf};
    #[cfg(target_os = "macos")]
    use std::{hash::{DefaultHasher, Hash, Hasher}, process::Command};

    use image::ImageFormat;

    fn png_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
        let img = image::load_from_memory_with_format(bytes, ImageFormat::Png)
            .ok()?
            .to_rgba8();
        let (w, h) = img.dimensions();
        Some((img.into_raw(), w, h))
    }

    fn icon_roots() -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            roots.push(PathBuf::from(xdg).join("icons"));
        }
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join(".local/share/icons"));
        }
        roots.push(PathBuf::from("/usr/share/icons"));
        roots.push(PathBuf::from("/usr/share/pixmaps"));
        roots
    }

    /// 主题目录尺寸优先级：48/64/128 这类中等尺寸最清晰，16/32 太小，scalable 是 SVG。
    fn icon_score(dir_name: &str) -> u32 {
        let digits: String = dir_name.chars().filter(|c| c.is_ascii_digit()).collect();
        let size = digits.parse::<u32>().unwrap_or(0);
        if (32..=128).contains(&size) {
            1000 - size.abs_diff(64)
        } else if size > 128 {
            500 - (size / 8).min(400)
        } else if size > 0 {
            100 + size
        } else {
            50 // scalable / 无尺寸目录
        }
    }

    /// 在图标根目录下按 freedesktop 主题约定查找：`<theme>/<size>/<category>/<name>.{png,svg}`，
    /// 以及扁平 `<root>/<name>.{png,svg}`。收集所有候选按尺寸打分选最优，避免先撞到 16x16 小图。
    fn find_in(root: &Path, stem: &str) -> Option<PathBuf> {
        let mut best: Option<(u32, PathBuf)> = None;
        let mut consider = |path: PathBuf, score: u32| {
            if path.is_file() && best.as_ref().map_or(true, |(s, _)| score > *s) {
                best = Some((score, path));
            }
        };
        for ext in ["png", "svg"] {
            let file = format!("{stem}.{ext}");
            consider(root.join(&file), 200);
            let Ok(themes) = std::fs::read_dir(root) else { continue };
            for theme in themes.flatten() {
                let tdir = theme.path();
                if !tdir.is_dir() {
                    continue;
                }
                consider(tdir.join(&file), 200);
                let Ok(sizes) = std::fs::read_dir(&tdir) else { continue };
                for size in sizes.flatten() {
                    let sdir = size.path();
                    if !sdir.is_dir() {
                        continue;
                    }
                    let score = icon_score(&size.file_name().to_string_lossy());
                    consider(sdir.join(&file), score);
                    // 主题目录常是 hicolor/<size>/<category> 三层（apps/mimetypes/...）。
                    if let Ok(cats) = std::fs::read_dir(&sdir) {
                        for cat in cats.flatten() {
                            if cat.path().is_dir() {
                                consider(cat.path().join(&file), score + 10);
                            }
                        }
                    }
                }
            }
        }
        best.map(|(_, p)| p)
    }

    /// 支持三种 `Icon=` 形式：绝对路径、相对 `.desktop` 所在目录的路径、freedesktop 主题名。
    fn find_icon(name: &str, desktop_dir: Option<&Path>) -> Option<PathBuf> {
        if !name.is_empty() && (name.contains('/') || name.contains('\\')) {
            let raw = PathBuf::from(name);
            let candidate = if raw.is_absolute() {
                raw
            } else {
                desktop_dir.map(|d| d.join(&raw)).unwrap_or(raw)
            };
            if candidate.is_file() {
                return Some(candidate);
            }
            // 路径可以省略扩展名（主题查找会自动补 .png/.svg）。
            for ext in ["png", "svg"] {
                let with_ext = candidate.with_extension(ext);
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
        // 图标名可能自带 .png/.svg 后缀，去掉再搜。
        let stem = name.rsplit_once('.').map_or(name, |(s, ext)| {
            if ext.eq_ignore_ascii_case("png") || ext.eq_ignore_ascii_case("svg") {
                s
            } else {
                name
            }
        });
        for root in icon_roots() {
            if let Some(path) = find_in(&root, stem) {
                return Some(path);
            }
        }
        None
    }

    fn is_elf(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let Ok(md) = std::fs::metadata(path) else {
            return false;
        };
        if md.permissions().mode() & 0o111 == 0 {
            return false;
        }
        let Ok(mut file) = std::fs::File::open(path) else {
            return false;
        };
        let mut magic = [0u8; 4];
        file.read_exact(&mut magic).is_ok() && magic == *b"\x7fELF"
    }

    /// 解析 `.desktop` 的 `[Desktop Entry]` 段里的 Icon=；跳过后续 Action 子段。
    fn desktop_icon_name(path: &Path) -> Option<String> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut in_entry = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_entry = line == "[Desktop Entry]";
                continue;
            }
            if in_entry {
                if let Some(icon) = line.strip_prefix("Icon=").map(str::trim) {
                    if !icon.is_empty() {
                        return Some(icon.to_string());
                    }
                }
            }
        }
        None
    }

    fn desktop_rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
        let name = desktop_icon_name(path)?;
        let file = find_icon(&name, path.parent())?;
        let bytes = std::fs::read(&file).ok()?;
        crate::fs::appimage_icon::decode_icon(&bytes)
    }

    #[cfg(target_os = "macos")]
    fn app_rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
        if path.extension().and_then(|e| e.to_str()) != Some("app") {
            return None;
        }
        let plist = std::fs::read_to_string(path.join("Contents/Info.plist")).ok()?;
        let after = plist.split("CFBundleIconFile").nth(1)?;
        let name = after
            .split("<string>")
            .nth(1)?
            .split("</string>")
            .next()?
            .trim();
        let name = if name.ends_with(".icns") {
            name.to_string()
        } else {
            format!("{name}.icns")
        };
        let icns = path.join("Contents/Resources").join(name);
        if !icns.is_file() {
            return None;
        }
        let mut hasher = DefaultHasher::new();
        icns.hash(&mut hasher);
        let out = crate::fs::ops::app_data_dir()
            .join("IconCache")
            .join(format!("{:016x}.png", hasher.finish()));
        if !out.is_file() {
            std::fs::create_dir_all(out.parent()?).ok()?;
            let status = Command::new("sips")
                .arg("-s")
                .arg("format")
                .arg("png")
                .arg(&icns)
                .arg("--out")
                .arg(&out)
                .status()
                .ok()?;
            if !status.success() {
                return None;
            }
        }
        png_rgba(&std::fs::read(out).ok()?)
    }

    pub(crate) fn platform_rgba(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
        #[cfg(target_os = "macos")]
        {
            if let Some(rgba) = app_rgba(path) {
                return Some(rgba);
            }
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext == "desktop" {
            if let Some(rgba) = desktop_rgba(path) {
                return Some(rgba);
            }
        }
        if is_elf(path) {
            if let Some(file) = find_icon("application-x-executable", None)
                .or_else(|| find_icon("applications-accessories", None))
            {
                if let Ok(bytes) = std::fs::read(file) {
                    return crate::fs::appimage_icon::decode_icon(&bytes);
                }
            }
        }
        None
    }
}

#[cfg(not(any(windows, unix)))]
fn platform_rgba(_target: &Path) -> Option<(Vec<u8>, u32, u32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pe_paths_are_detected_case_insensitively() {
        assert!(is_pe_path(Path::new(r"C:\Apps\git-bash.EXE")));
        assert!(is_pe_path(Path::new("/opt/lib/plugin.dll")));
        assert!(!is_pe_path(Path::new("/tmp/note.txt")));
    }

    #[test]
    fn appimage_paths_are_detected_case_insensitively() {
        assert!(is_appimage_path(Path::new("/opt/App.AppImage")));
        assert!(is_appimage_path(Path::new("/opt/app.appimage")));
        assert!(!is_appimage_path(Path::new("/opt/app.exe")));
    }

    #[test]
    fn deb_paths_are_detected_case_insensitively() {
        assert!(is_deb_path(Path::new("/opt/apps/hoppscotch.DEB")));
        assert!(is_deb_path(Path::new("/var/cache/apt/archives/app.deb")));
        assert!(!is_deb_path(Path::new("/opt/apps/app.zip")));
    }

    #[test]
    fn msi_paths_use_embedded_installer_icon() {
        assert!(is_msi_path(Path::new("/opt/apps/Setup.MSI")));
        assert!(is_msi_path(Path::new(r"C:\Apps\setup.msi")));
        assert!(!is_msi_path(Path::new("/opt/apps/setup.exe")));
        let icon = MSI_ICON.as_ref().expect("内嵌 MSI 图标应可解码");
        assert_eq!((icon.1, icon.2), (93, 73));
        assert_eq!(icon.0.len(), 93 * 73 * 4);
    }

    #[test]
    fn async_icon_extraction_returns_placeholder_then_flips_token() {
        let cache = IconCache::new();
        let key = Path::new("/tmp/filemgr-async-icon-test.exe");
        let px = vec![255u8; 16];
        let (got_id, got_token) = cache
            .cached_async(key, false, move || Some((px, 2, 2)))
            .expect("应返回占位");
        // 组合期立即拿到占位（token=0），不等待后台提取。
        assert_eq!(got_token, 0);
        // 重复调用应命中同一占位，不重复派发任务。
        let again = cache.cached_async(key, false, || None).expect("应命中缓存");
        assert_eq!(again, (got_id, 0));

        // 排空主线程队列让 done 回投 submitDecoded，再等 READY 翻转。
        for _ in 0..50 {
            rustmp::runtime::prelude::drainMainTasks();
            if READY.lock().map(|r| r.contains_key(&got_id)).unwrap_or(false) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let flipped = cache.cached_async(key, false, || None).expect("应命中缓存");
        assert_eq!(flipped.0, got_id, "id 应稳定");
        assert_eq!(flipped.1, 1, "解码就绪后 token 应翻转");
    }

    #[test]
    fn disk_icon_cache_roundtrip_and_invalidation() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-icon-cache-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app.exe");
        let px = vec![10u8, 20, 30, 255, 40, 50, 60, 255];
        std::fs::write(&file, b"fake exe v1").unwrap();
        assert!(read_cached_rgba_in(&dir, &file).is_none(), "首次应未命中");

        write_cached_rgba_in(&dir, &file, &px, 2, 1);
        assert_eq!(read_cached_rgba_in(&dir, &file), Some((px.clone(), 2, 1)));

        // 内容变了（长度不同）应让缓存失效。
        std::fs::write(&file, b"fake exe v2, longer").unwrap();
        assert!(
            read_cached_rgba_in(&dir, &file).is_none(),
            "文件指纹变化后不应命中旧缓存"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupted_icon_cache_is_treated_as_miss() {
        let dir = std::env::temp_dir().join(format!(
            "filemgr-icon-cache-bad-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app.exe");
        std::fs::write(&file, b"x").unwrap();
        let target = cache_path_in(&dir, &file);
        std::fs::write(&target, b"garbage").unwrap();
        assert!(read_cached_rgba_in(&dir, &file).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn relative_symlink_target_is_resolved() {
        let root = std::env::temp_dir().join(format!("filemgr-link-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&root);
        let file = root.join("target.bin");
        let link = root.join("link.bin");
        std::fs::write(&file, b"x").unwrap();
        if std::os::unix::fs::symlink("target.bin", &link).is_err() {
            return;
        }
        assert_eq!(link_target(&link), Some(file));
        std::fs::remove_dir_all(root).ok();
    }
}
