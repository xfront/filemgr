//! 按系统默认打开应用解析文件图标（freedesktop 关联链）。
//!
//! 目标是「文件的图标与其默认打开应用的图标一致」：
//! 路径扩展名 / 文件名 → MIME 类型 → 默认 `.desktop` → `Icon=` → 图标主题文件 → RGBA。
//! 全程纯 Rust 读 freedesktop 标准数据库，不调用 `xdg-mime` / `gio`，后台线程可执行：
//!
//! - `globs2`（`$XDG_DATA_HOME/mime` 与 `$XDG_DATA_DIRS/mime`）与 `/etc/mime.types` 推断 MIME；
//! - `mimeapps.list`（`[Default Applications]` / `[Added Associations]`）与旧 `defaults.list`
//!   按 XDG 优先级决定默认应用；`mimeinfo.cache` 兜底；
//! - 所有 `*.desktop` 都参与解析（不限「打开方式」对话框的候选过滤），`Icon=` 支持
//!   绝对路径、相对 `.desktop` 路径与图标主题名；
//! - 主题图标复用 `shell_icon::unix_impl::find_icon`，解码复用 `appimage_icon::decode_icon`
//!   （PNG/JPEG/GIF/WebP/BMP/TIFF/ICO/SVG/SVGZ/XPM）。
//!
//! 解析结果随 `assoc_fingerprint()` 失效：系统默认应用变更后，磁盘/进程内图标缓存会重建。

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::collections::{HashMap, HashSet};
    use std::hash::{Hash, Hasher};
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use crate::fs::appimage_icon::decode_icon;
    use crate::fs::shell_icon::unix_impl::{desktop_icon_name, find_icon};
    use std::collections::hash_map::DefaultHasher;

    /// 单次关联指纹的缓存时长：避免组合期每帧对每个可见文件反复 stat 配置文件。
    const FP_TTL: Duration = Duration::from_secs(1);

    static FP_CACHE: LazyLock<Mutex<(Instant, u64)>> =
        LazyLock::new(|| Mutex::new((Instant::now() - FP_TTL, 0)));

    /// 解析数据库缓存；指纹变化时重建，避免每次取图标都重读 globs2 / mime.types。
    static DB: LazyLock<Mutex<Option<AssocDb>>> = LazyLock::new(|| Mutex::new(None));

    enum Tok {
        Lit(u8),
        Any,
        Class(Vec<u8>),
    }

    struct AssocDb {
        epoch: u64,
        /// globs2 的 `*.suffix` 项：`(priority, tokens, mime)`。
        globs: Vec<(u32, Vec<Tok>, String)>,
        /// globs2 的精确文件名项：`(name_lower, mime)`。
        exact: Vec<(String, String)>,
        /// `/etc/mime.types` 的 `ext -> mime`。
        mime_types: HashMap<String, String>,
        /// 按 XDG 优先级排序的 `mimeapps.list` / `defaults.list`。
        assoc_files: Vec<PathBuf>,
        /// 所有 `mimeinfo.cache`。
        cache_files: Vec<PathBuf>,
        desktop_dirs: Vec<PathBuf>,
    }

    fn hash_of<T: Hash>(v: &T) -> u64 {
        let mut h = DefaultHasher::new();
        v.hash(&mut h);
        h.finish()
    }

    fn push_unique(out: &mut Vec<PathBuf>, path: PathBuf) {
        if !out.contains(&path) {
            out.push(path);
        }
    }

    fn xdg_config_home() -> Option<PathBuf> {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }

    fn xdg_data_home() -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    }

    fn xdg_dirs(var: &str, fallback: &[&str]) -> Vec<PathBuf> {
        std::env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(|v| std::env::split_paths(&v).collect())
            .unwrap_or_else(|| fallback.iter().map(PathBuf::from).collect())
    }

    fn mime_db_files() -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(home) = xdg_data_home() {
            push_unique(&mut out, home.join("mime/globs2"));
        }
        for d in xdg_dirs("XDG_DATA_DIRS", &["/usr/local/share", "/usr/share"]) {
            push_unique(&mut out, d.join("mime/globs2"));
        }
        push_unique(&mut out, PathBuf::from("/usr/share/mime/globs2"));
        out
    }

    /// 按 freedesktop 优先级列出 `mimeapps.list` 与旧 `defaults.list`。
    fn assoc_files() -> Vec<PathBuf> {
        let mut lists = Vec::new();
        if let Some(cfg) = xdg_config_home() {
            push_unique(&mut lists, cfg.join("mimeapps.list"));
        }
        for d in xdg_dirs("XDG_CONFIG_DIRS", &["/etc/xdg"]) {
            push_unique(&mut lists, d.join("mimeapps.list"));
        }
        if let Some(data) = xdg_data_home() {
            push_unique(&mut lists, data.join("applications/mimeapps.list"));
        }
        for d in xdg_dirs("XDG_DATA_DIRS", &["/usr/local/share", "/usr/share"]) {
            push_unique(&mut lists, d.join("applications/mimeapps.list"));
        }
        push_unique(&mut lists, PathBuf::from("/usr/share/applications/mimeapps.list"));
        // defaults.list 是旧规范，整体低于 mimeapps.list。
        let mut defaults = Vec::new();
        if let Some(data) = xdg_data_home() {
            push_unique(&mut defaults, data.join("applications/defaults.list"));
        }
        for d in xdg_dirs("XDG_DATA_DIRS", &["/usr/local/share", "/usr/share"]) {
            push_unique(&mut defaults, d.join("applications/defaults.list"));
        }
        push_unique(&mut defaults, PathBuf::from("/usr/share/applications/defaults.list"));
        lists.extend(defaults);
        lists
    }

    /// 指纹涵盖所有会影响默认应用解析的文件（配置、缓存、globs2、desktop 目录）。
    fn assoc_files_all() -> Vec<PathBuf> {
        let mut all = assoc_files();
        let mut dirs = crate::fs::open_with::desktop_dirs();
        dirs.sort();
        dirs.dedup();
        for d in &dirs {
            push_unique(&mut all, d.join("mimeinfo.cache"));
        }
        for m in mime_db_files() {
            push_unique(&mut all, m);
        }
        push_unique(&mut all, PathBuf::from("/etc/mime.types"));
        all
    }

    /// 强制关联指纹与数据库在下次访问时重算（用户在应用内改了默认打开方式）。
    pub(crate) fn invalidate_fingerprint() {
        if let Ok(mut guard) = FP_CACHE.lock() {
            *guard = (Instant::now() - FP_TTL, 0);
        }
        if let Ok(mut db) = DB.lock() {
            *db = None;
        }
    }

    /// 系统关联状态指纹：任一相关文件的 mtime / 长度变化都会让图标缓存失效。
    pub(crate) fn assoc_fingerprint() -> u64 {
        if let Ok(guard) = FP_CACHE.lock() {
            if guard.0.elapsed() < FP_TTL {
                return guard.1;
            }
        }
        let mut h = DefaultHasher::new();
        for path in assoc_files_all() {
            if let Ok(md) = std::fs::metadata(&path) {
                path.hash(&mut h);
                if let Some(mt) = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
                    mt.as_secs().hash(&mut h);
                    mt.subsec_nanos().hash(&mut h);
                }
                md.len().hash(&mut h);
            }
        }
        // desktop 目录里文件的增删也应刷新（如用户新装应用后改了关联）。
        for dir in crate::fs::open_with::desktop_dirs() {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                let mut names: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
                names.sort();
                for p in names {
                    p.hash(&mut h);
                }
            }
        }
        let fp = h.finish();
        if let Ok(mut guard) = FP_CACHE.lock() {
            *guard = (Instant::now(), fp);
        }
        fp
    }

    fn parse_pat(pat: &str) -> Option<Vec<Tok>> {
        let b = pat.as_bytes();
        let mut toks = Vec::new();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'?' => {
                    toks.push(Tok::Any);
                    i += 1;
                }
                b'[' => {
                    let start = i + 1;
                    let mut end = start;
                    while end < b.len() && b[end] != b']' {
                        end += 1;
                    }
                    if end >= b.len() || end == start {
                        return None;
                    }
                    toks.push(Tok::Class(b[start..end].to_vec()));
                    i = end + 1;
                }
                c => {
                    toks.push(Tok::Lit(c));
                    i += 1;
                }
            }
        }
        (!toks.is_empty()).then_some(toks)
    }

    /// globs2 的 `*.suffix` 匹配：文件名以 `.` + pat 结尾，pat 中支持 `?` 与字符类。
    fn suffix_matches(name: &str, toks: &[Tok]) -> bool {
        let lower = name.to_ascii_lowercase();
        let nb = lower.as_bytes();
        if nb.len() < toks.len() + 1 {
            return false;
        }
        let start = nb.len() - toks.len();
        if nb[start - 1] != b'.' {
            return false;
        }
        for (i, tok) in toks.iter().enumerate() {
            let c = nb[start + i];
            let ok = match tok {
                Tok::Lit(l) => c == *l,
                Tok::Any => true,
                Tok::Class(set) => set.contains(&c),
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn load_globs2(text: &str, db: &mut AssocDb) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((prio, rest)) = line.split_once(':') else { continue };
            let Some((mime, glob)) = rest.split_once(':') else { continue };
            let Ok(priority) = prio.parse::<u32>() else { continue };
            let glob = glob.trim();
            if let Some(suffix) = glob.strip_prefix('*') {
                if let Some(toks) = parse_pat(suffix.trim_start_matches('.')) {
                    db.globs.push((priority, toks, mime.to_string()));
                }
            } else {
                db.exact.push((glob.to_ascii_lowercase(), mime.to_string()));
            }
        }
    }

    fn load_mime_types(text: &str, db: &mut AssocDb) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(mime) = parts.next() else { continue };
            if !mime.contains('/') {
                continue;
            }
            for ext in parts {
                db.mime_types
                    .entry(ext.to_ascii_lowercase())
                    .or_insert_with(|| mime.to_string());
            }
        }
    }

    fn build_db(epoch: u64) -> AssocDb {
        let mut db = AssocDb {
            epoch,
            globs: Vec::new(),
            exact: Vec::new(),
            mime_types: HashMap::new(),
            assoc_files: assoc_files(),
            cache_files: Vec::new(),
            desktop_dirs: crate::fs::open_with::desktop_dirs(),
        };
        for f in mime_db_files() {
            if let Ok(text) = std::fs::read_to_string(&f) {
                load_globs2(&text, &mut db);
            }
        }
        if let Ok(text) = std::fs::read_to_string("/etc/mime.types") {
            load_mime_types(&text, &mut db);
        }
        let mut caches: Vec<PathBuf> = db.desktop_dirs.iter().map(|d| d.join("mimeinfo.cache")).collect();
        caches.sort();
        caches.dedup();
        db.cache_files = caches;
        db
    }

    fn with_db<R>(f: impl FnOnce(&AssocDb) -> R) -> R {
        let epoch = assoc_fingerprint();
        let mut slot = DB.lock().expect("关联数据库锁");
        if slot.as_ref().is_none_or(|db| db.epoch != epoch) {
            *slot = Some(build_db(epoch));
        }
        f(slot.as_ref().unwrap())
    }

    /// 内置兜底表：globs2 与 /etc/mime.types 都不存在时仍能解析常见类型。
    fn builtin_mime(ext: &str) -> Option<&'static str> {
        Some(match ext.to_ascii_lowercase().as_str() {
            "txt" | "text" | "log" | "md" | "ini" | "conf" | "cfg" => "text/plain",
            "html" | "htm" | "xhtml" => "text/html",
            "css" => "text/css",
            "csv" => "text/csv",
            "js" | "mjs" => "text/javascript",
            "json" => "application/json",
            "xml" => "application/xml",
            "yaml" | "yml" => "application/yaml",
            "pdf" => "application/pdf",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "bmp" => "image/bmp",
            "svg" | "svgz" => "image/svg+xml",
            "ico" => "image/x-icon",
            "mp3" => "audio/mpeg",
            "wav" => "audio/x-wav",
            "ogg" => "audio/ogg",
            "mp4" | "m4v" => "video/mp4",
            "mkv" => "video/x-matroska",
            "webm" => "video/webm",
            "zip" => "application/zip",
            "tar" => "application/x-tar",
            "gz" => "application/gzip",
            "7z" => "application/x-7z-compressed",
            "rar" => "application/vnd.rar",
            "deb" => "application/vnd.debian.binary-package",
            "iso" => "application/x-iso9660-image",
            "doc" => "application/msword",
            "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "xls" => "application/vnd.ms-excel",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "ppt" => "application/vnd.ms-powerpoint",
            "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            "sh" => "application/x-shellscript",
            "desktop" => "application/x-desktop",
            _ => return None,
        })
    }

    /// 按文件名（扩展名）推断可能的 MIME 类型，按匹配优先级排序。
    fn mime_for_path(path: &Path) -> Vec<String> {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let ext = path
            .extension()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        with_db(|db| {
            let mut found: Vec<(u32, usize, String)> = Vec::new();
            for (prio, toks, mime) in &db.globs {
                if suffix_matches(&name, toks) {
                    found.push((*prio, toks.len(), mime.clone()));
                }
            }
            for (exact, mime) in &db.exact {
                if exact == &name {
                    found.push((100, name.len(), mime.clone()));
                }
            }
            found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            let mut out: Vec<String> = Vec::new();
            for (_, _, mime) in found {
                if !out.contains(&mime) {
                    out.push(mime);
                }
            }
            if let Some(mime) = db.mime_types.get(&ext) {
                if !out.contains(mime) {
                    out.push(mime.clone());
                }
            }
            if let Some(mime) = builtin_mime(&ext) {
                if !out.contains(&mime.to_string()) {
                    out.push(mime.to_string());
                }
            }
            out
        })
    }

    /// 解析 ini 风格的 `[Section]` 下 `key=value`；返回第一个命中 section 的值集合。
    fn ini_values(text: &str, section: &str, key: &str) -> Option<Vec<String>> {
        let mut in_section = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_section = line == section;
                continue;
            }
            if !in_section {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == key {
                    let ids: Vec<String> = v
                        .split(';')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    if !ids.is_empty() {
                        return Some(ids);
                    }
                }
            }
        }
        None
    }

    /// 按 XDG 优先级查 `[Default Applications]`；第一个给出该 MIME 的文件胜出。
    fn default_desktop_ids(mime: &str) -> Vec<String> {
        with_db(|db| {
            for file in &db.assoc_files {
                if let Ok(text) = std::fs::read_to_string(file) {
                    if let Some(ids) = ini_values(&text, "[Default Applications]", mime) {
                        return ids;
                    }
                }
            }
            Vec::new()
        })
    }

    /// 用户添加的关联，优先级低于 Default Applications，高于 mimeinfo.cache。
    fn added_desktop_ids(mime: &str) -> Vec<String> {
        with_db(|db| {
            for file in &db.assoc_files {
                if let Ok(text) = std::fs::read_to_string(file) {
                    if let Some(ids) = ini_values(&text, "[Added Associations]", mime) {
                        return ids;
                    }
                }
            }
            Vec::new()
        })
    }

    /// `mimeinfo.cache` 的 `[MIME Cache]`：已注册能处理该 MIME 的应用。
    fn cache_desktop_ids(mime: &str) -> Vec<String> {
        with_db(|db| {
            for file in &db.cache_files {
                if let Ok(text) = std::fs::read_to_string(file) {
                    if let Some(ids) = ini_values(&text, "[MIME Cache]", mime) {
                        return ids;
                    }
                }
            }
            Vec::new()
        })
    }

    fn desktop_path(id: &str) -> Option<PathBuf> {
        let name = id.rsplit(['/', '\\']).next()?;
        let file = if name.ends_with(".desktop") {
            name.to_string()
        } else {
            format!("{name}.desktop")
        };
        with_db(|db| {
            db.desktop_dirs
                .iter()
                .map(|d| d.join(&file))
                .find(|p| p.is_file())
        })
    }

    /// 从任意 `.desktop` 的 `Icon=` 解析出图标 RGBA（绝对路径 / 相对路径 / 主题名）。
    fn desktop_icon_from_path(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
        let icon = desktop_icon_name(path)?;
        let file = find_icon(&icon, path.parent())?;
        let bytes = std::fs::read(&file).ok()?;
        decode_icon(&bytes)
    }

    fn desktop_icon_rgba(id: &str) -> Option<(Vec<u8>, u32, u32)> {
        desktop_icon_from_path(&desktop_path(id)?)
    }

    /// 主线程读取用户在「打开方式」里保存的默认应用；只取 `desktop:` 形式，
    /// 返回 `.desktop` 文件名供后台线程解析图标（后台不得触碰 `MainCell`）。
    pub(crate) fn user_default_desktop(ext: &str) -> Option<String> {
        let id = crate::state::default_open_with(ext)?;
        let name = id.strip_prefix("desktop:")?;
        (!name.is_empty()).then(|| name.to_string())
    }

    /// 解析 `path` 默认打开应用的图标；失败返回 `None` 由调用方回退矢量字形。
    pub(crate) fn rgba(path: &Path, user_default: Option<&str>) -> Option<(Vec<u8>, u32, u32)> {
        if path.is_dir() {
            return None;
        }
        if let Some(id) = user_default {
            if let Some(rgba) = desktop_icon_rgba(id) {
                return Some(rgba);
            }
        }
        let mimes = mime_for_path(path);
        let mut tried = HashSet::new();
        for mime in &mimes {
            for id in default_desktop_ids(mime)
                .into_iter()
                .chain(added_desktop_ids(mime))
                .chain(cache_desktop_ids(mime))
            {
                if !tried.insert(id.clone()) {
                    continue;
                }
                if let Some(rgba) = desktop_icon_rgba(&id) {
                    return Some(rgba);
                }
            }
        }
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn builtin_mime_covers_common_extensions() {
            assert_eq!(builtin_mime("PDF"), Some("application/pdf"));
            assert_eq!(builtin_mime("png"), Some("image/png"));
            assert_eq!(builtin_mime("unknownext"), None);
        }

        #[test]
        fn globs2_suffix_matching_supports_char_class_and_double_ext() {
            let toks = parse_pat("[ch]").unwrap();
            assert!(suffix_matches("main.c", &toks));
            assert!(suffix_matches("main.H", &toks));
            assert!(!suffix_matches("main.cpp", &toks));
            let toks = parse_pat("tar.gz").unwrap();
            assert!(suffix_matches("a.tar.gz", &toks));
            assert!(!suffix_matches("star.gz", &toks));
        }

        #[test]
        fn ini_values_reads_only_requested_section() {
            let text = "[Default Applications]\npdf=viewer.desktop;other.desktop;\n\
                        [Added Associations]\npdf=editor.desktop\n";
            assert_eq!(
                ini_values(text, "[Default Applications]", "pdf"),
                Some(vec!["viewer.desktop".into(), "other.desktop".into()])
            );
            assert_eq!(
                ini_values(text, "[Added Associations]", "pdf"),
                Some(vec!["editor.desktop".into()])
            );
            assert_eq!(ini_values(text, "[Default Applications]", "png"), None);
        }

        #[test]
        fn registered_types_resolve_to_desktop_apps() {
            for name in ["a.zip", "a.pdf", "a.png", "a.html", "a.mp4", "a.csv"] {
                let mimes = mime_for_path(Path::new(name));
                let ids: Vec<String> = mimes
                    .iter()
                    .flat_map(|m| {
                        default_desktop_ids(m)
                            .into_iter()
                            .chain(added_desktop_ids(m))
                            .chain(cache_desktop_ids(m))
                    })
                    .collect();
                assert!(!ids.is_empty(), "{name} 应解析到关联应用: {mimes:?}");
                assert!(
                    ids.iter().any(|id| desktop_icon_rgba(id).is_some()),
                    "{name} 的关联应用图标应可解码: {mimes:?} {ids:?}"
                );
            }
        }

        #[test]
        fn mime_for_path_uses_system_database() {
            let mimes = mime_for_path(Path::new("/tmp/sample.pdf"));
            assert!(mimes.iter().any(|m| m == "application/pdf"), "{mimes:?}");
            let mimes = mime_for_path(Path::new("/tmp/photo.png"));
            assert!(mimes.iter().any(|m| m == "image/png"), "{mimes:?}");
        }

        #[test]
        fn desktop_icon_supports_absolute_and_relative_icon_paths() {
            fn png_1x1(hex: &str) -> Vec<u8> {
                let svg = format!(
                    "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2\" height=\"2\"><rect width=\"2\" height=\"2\" fill=\"#{hex}\"/></svg>"
                );
                let (px, w, h) = decode_icon(svg.as_bytes()).unwrap();
                // 用 PNG 重新编码，验证绝对路径/相对路径分支读取真实位图文件。
                let img = image::RgbaImage::from_raw(w, h, px).unwrap();
                let mut out = std::io::Cursor::new(Vec::new());
                image::codecs::png::PngEncoder::new(&mut out)
                    .write_image(
                        img.as_raw(),
                        w,
                        h,
                        image::ColorType::Rgba8.into(),
                    )
                    .unwrap();
                out.into_inner()
            }
            use image::ImageEncoder;
            let dir = std::env::temp_dir().join(format!("filemgr-defapp-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let abs_icon = dir.join("abs.png");
            std::fs::write(&abs_icon, png_1x1("ff0000")).unwrap();
            std::fs::write(dir.join("rel.png"), png_1x1("00ff00")).unwrap();
            let abs_desktop = dir.join("abs.desktop");
            std::fs::write(
                &abs_desktop,
                format!("[Desktop Entry]\nName=Abs\nIcon={}\n[Desktop Action X]\nIcon=other\n", abs_icon.display()),
            )
            .unwrap();
            let rel_desktop = dir.join("rel.desktop");
            std::fs::write(&rel_desktop, "[Desktop Entry]\nName=Rel\nIcon=rel.png\n").unwrap();

            let (px, w, h) = desktop_icon_from_path(&abs_desktop).expect("绝对路径 Icon 应可解码");
            assert_eq!((w, h), (256, 256));
            assert_eq!(&px[0..4], &[255, 0, 0, 255]);
            let (px, _, _) = desktop_icon_from_path(&rel_desktop).expect("相对路径 Icon 应可解码");
            assert_eq!(&px[0..4], &[0, 255, 0, 255]);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) use imp::{assoc_fingerprint, invalidate_fingerprint, rgba, user_default_desktop};

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub(crate) fn assoc_fingerprint() -> u64 {
    0
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub(crate) fn invalidate_fingerprint() {}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub(crate) fn user_default_desktop(_ext: &str) -> Option<String> {
    None
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
pub(crate) fn rgba(_path: &std::path::Path, _user_default: Option<&str>) -> Option<(Vec<u8>, u32, u32)> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn non_unix_default_app_icon_is_inert() {
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        {
            assert_eq!(super::assoc_fingerprint(), 0);
            assert!(super::rgba(std::path::Path::new("/tmp/a.pdf"), None).is_none());
        }
    }
}
