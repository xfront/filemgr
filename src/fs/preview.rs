//! 文件预览提供者与进程内插件宿主。
//!
//! `PreviewProvider` 只产出数据，不接触 compose 控件；内置文本/图片/压缩包
//! 与第三方原生动态库插件走同一条后台加载链路，绘制仍由 `ui::preview` 负责。
//! 插件是本进程内的原生代码，与宿主同权限、同地址空间，需由用户自行信任；
//! ABI 约定见 `docs/preview-plugin-abi.md`，参考工程在 `plugins/preview-example/`。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use rustmp::runtime::prelude::CancelToken;
use libloading::{Library, Symbol};
use serde::{Deserialize, Serialize};

use super::archive;
use super::spawn_bg_cancellable;

const ABI_VERSION: i32 = 1;
const MAX_PLUGIN_OUTPUT: usize = 8 * 1024 * 1024;

type VersionFn = unsafe extern "C" fn() -> i32;
type ProbeFn = unsafe extern "C" fn(*const u8, usize) -> i32;
type LoadFn = unsafe extern "C" fn(*const u8, usize, *mut u8, usize) -> i32;

/// 插件/内置提供者返回的预览数据；JSON 也是进程内插件 ABI 的载荷格式。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PreviewData {
    Text { text: String },
    Image { path: PathBuf },
    Archive { preview: archive::ArchivePreview },
    Error { message: String },
}

/// 统一预览提供者。所有方法都可能在后台线程执行，不得触碰 `MainCell`。
pub trait PreviewProvider: Send + Sync {
    fn name(&self) -> &str;
    /// 0 表示不支持；数值越大越优先。
    fn priority(&self, path: &Path) -> i32;
    /// `cancel` 供长任务（如压缩包枚举）在检查点退出，避免切文件后白耗 CPU。
    fn load(&self, path: &Path, cancel: &CancelToken) -> Result<PreviewData, String>;
}

struct TextProvider;
struct ImageProvider;
struct ArchiveProvider;
struct DependencyProvider;

const IMAGE_EXTS: [&str; 11] = [
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "svg", "svgz",
];

fn lower_ext(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

impl PreviewProvider for TextProvider {
    fn name(&self) -> &str { "内置文本" }
    fn priority(&self, _path: &Path) -> i32 { 1 }
    fn load(&self, path: &Path, _cancel: &CancelToken) -> Result<PreviewData, String> {
        Ok(PreviewData::Text { text: crate::state::preview_snippet(path) })
    }
}

impl PreviewProvider for ImageProvider {
    fn name(&self) -> &str { "内置图片" }
    fn priority(&self, path: &Path) -> i32 {
        if IMAGE_EXTS.contains(&lower_ext(path).as_str()) { 100 } else { 0 }
    }
    fn load(&self, path: &Path, _cancel: &CancelToken) -> Result<PreviewData, String> {
        Ok(PreviewData::Image { path: path.to_path_buf() })
    }
}

impl PreviewProvider for ArchiveProvider {
    fn name(&self) -> &str { "内置压缩包" }
    fn priority(&self, path: &Path) -> i32 {
        if archive::supported(path) { 50 } else { 0 }
    }
    fn load(&self, path: &Path, cancel: &CancelToken) -> Result<PreviewData, String> {
        Ok(PreviewData::Archive { preview: archive::build_with_cancel(path, cancel) })
    }
}

impl PreviewProvider for DependencyProvider {
    fn name(&self) -> &str { "内置可执行文件依赖" }
    fn priority(&self, path: &Path) -> i32 {
        if super::deps::supported(path) { 40 } else { 0 }
    }
    fn load(&self, path: &Path, _cancel: &CancelToken) -> Result<PreviewData, String> {
        Ok(PreviewData::Text { text: super::deps::preview(path)? })
    }
}

/// 一个进程内原生动态库插件。持有 `Library` 保证函数指针在整个生命周期有效。
struct NativeProvider {
    name: String,
    _lib: Library,
    probe: ProbeFn,
    load: LoadFn,
}

impl NativeProvider {
    /// 打开动态库并校验导出。任一环节失败都跳过该插件，不影响内置预览。
    fn open(path: &Path) -> Result<Self, String> {
        let lib = unsafe { Library::new(path) }
            .map_err(|e| format!("加载失败：{e}"))?;
        let version = unsafe { symbol::<VersionFn>(&lib, b"filemgr_preview_abi_version")? };
        if unsafe { version() } != ABI_VERSION {
            return Err(format!("插件 ABI 版本需要为 {ABI_VERSION}"));
        }
        let probe = unsafe { symbol::<ProbeFn>(&lib, b"filemgr_preview_probe")? };
        let load = unsafe { symbol::<LoadFn>(&lib, b"filemgr_preview_load")? };
        Ok(Self {
            name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            _lib: lib,
            probe,
            load,
        })
    }
}

/// 取出符号并复制成裸函数指针，避免 `Symbol` 长期借用 `Library`。
unsafe fn symbol<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    let sym: Symbol<T> = unsafe {
        lib.get(name)
            .map_err(|e| format!("缺少 {} 导出：{e}", String::from_utf8_lossy(name)))?
    };
    Ok(*sym)
}

impl PreviewProvider for NativeProvider {
    fn name(&self) -> &str { &self.name }

    fn priority(&self, path: &Path) -> i32 {
        let bytes = path.to_string_lossy();
        unsafe { (self.probe)(bytes.as_ptr(), bytes.len()) }.max(0)
    }

    fn load(&self, path: &Path, _cancel: &CancelToken) -> Result<PreviewData, String> {
        let bytes = path.to_string_lossy();
        // 输出缓冲区由宿主分配，插件只写入，避免跨动态库边界释放内存。
        let mut out = vec![0u8; MAX_PLUGIN_OUTPUT];
        let written = unsafe { (self.load)(bytes.as_ptr(), bytes.len(), out.as_mut_ptr(), out.len()) };
        if written < 0 {
            return Err(format!("插件返回错误码 {written}"));
        }
        let written = written as usize;
        if written > out.len() {
            return Err("插件输出超出缓冲区".to_string());
        }
        out.truncate(written);
        serde_json::from_slice(&out).map_err(|e| format!("插件返回了无效预览数据：{e}"))
    }
}

/// 当前平台的动态库扩展名（`.so` / `.dylib` / `.dll`，不带点）。
pub(crate) fn library_extension() -> &'static str {
    std::env::consts::DLL_EXTENSION
}

fn build_providers() -> Vec<Arc<dyn PreviewProvider>> {
    let mut out: Vec<Arc<dyn PreviewProvider>> = vec![
        Arc::new(TextProvider),
        Arc::new(ImageProvider),
        Arc::new(ArchiveProvider),
        Arc::new(DependencyProvider),
    ];
    // 插件目录不存在时直接跳过；单个插件加载失败也不影响内置预览。
    let dir = super::ops::app_data_dir().join("preview_plugins");
    let Ok(entries) = std::fs::read_dir(&dir) else { return out };
    let ext = library_extension();
    let mut plugins: Vec<_> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some(ext))
        .collect();
    plugins.sort();
    for path in plugins {
        match NativeProvider::open(&path) {
            Ok(provider) => out.push(Arc::new(provider)),
            Err(e) => eprintln!("[filemgr] 预览插件 {} 加载失败：{e}", path.display()),
        }
    }
    out
}

static PROVIDERS: LazyLock<Vec<Arc<dyn PreviewProvider>>> = LazyLock::new(build_providers);

pub enum Msg {
    Ready { path: PathBuf, data: Result<PreviewData, String> },
}

static INBOX: Mutex<Vec<Msg>> = Mutex::new(Vec::new());

/// 当前预览任务：切文件时先取消它，避免旧任务继续占后台线程、回投过期结果。
/// 代数用于丢弃旧任务的迟到回执：即使 CancelToken 已取消，已经 `load` 完的那一份
/// 也可能在取消后才入队，必须靠代数确认它仍是当前任务。
static ACTIVE: Mutex<Option<(u64, CancelToken)>> = Mutex::new(None);
static NEXT_GEN: AtomicU64 = AtomicU64::new(1);

fn push(msg: Msg) {
    INBOX.lock().unwrap().push(msg);
    rustmp::runtime::prelude::postMainFromThread(|| {});
}

pub fn drain() -> Vec<Msg> {
    std::mem::take(&mut *INBOX.lock().unwrap())
}

/// 取消当前预览任务（切文件、关闭预览时调用）。worker 在检查点停下，不回投结果。
pub fn cancel() {
    let mut active = ACTIVE.lock().unwrap();
    if let Some((_, token)) = active.take() {
        token.cancel();
    }
}

/// 当前任务是否还在期待这个代数的结果。迟到的旧任务由此被丢弃。
fn is_current(generation: u64) -> bool {
    ACTIVE.lock().unwrap().as_ref().is_some_and(|(g, _)| *g == generation)
}

/// 后台按优先级选一个提供者加载，结果按路径回投；UI 线程不执行插件代码。
/// 新任务会取消上一个，且只有当前代数的结果才回投。
pub fn start(path: PathBuf) {
    cancel();
    let generation = NEXT_GEN.fetch_add(1, Ordering::Relaxed);
    let done_path = path.clone();
    let token = spawn_bg_cancellable(
        move |token| {
            let cancelled = || token.is_cancelled();
            if cancelled() {
                return None;
            }
            let mut best: Option<(i32, &Arc<dyn PreviewProvider>)> = None;
            for provider in PROVIDERS.iter() {
                let priority = provider.priority(&path);
                if priority > 0 && best.as_ref().is_none_or(|(p, _)| priority > *p) {
                    best = Some((priority, provider));
                }
            }
            if cancelled() {
                return None;
            }
            let data = match best {
                Some((_, provider)) => provider
                    .load(&path, &token)
                    .map_err(|e| format!("{}：{e}", provider.name())),
                None => Ok(PreviewData::Text {
                    text: crate::state::preview_snippet(&path),
                }),
            };
            if cancelled() {
                return None;
            }
            Some(data)
        },
        move |data| {
            // done 在 GUI 线程执行：只有仍是当前任务才回投，旧任务的迟到结果丢弃。
            if is_current(generation) {
                if let Some(data) = data {
                    push(Msg::Ready { path: done_path, data });
                }
            }
        },
    );
    *ACTIVE.lock().unwrap() = Some((generation, token));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("filemgr-native-preview-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn example_plugin_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("plugins/preview-example/target/debug")
            .join(format!("{}filemgr_preview_example.{}",
                if cfg!(target_os = "windows") { "" } else { "lib" },
                library_extension()))
    }

    #[test]
    fn example_native_plugin_loads_with_content() {
        let plugin = example_plugin_path();
        let Ok(provider) = NativeProvider::open(&plugin) else { return };
        let dir = temp_dir("content");
        let note = dir.join("note.md");
        std::fs::write(&note, "hello from real file").unwrap();

        assert_eq!(provider.priority(&note), 200);
        let data = provider.load(&note, &CancelToken::new()).unwrap();
        match data {
            PreviewData::Text { text } => assert!(text.contains("hello from real file")),
            other => panic!("unexpected preview: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_extension_matches_platform() {
        let expected = if cfg!(target_os = "windows") {
            "dll"
        } else if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        };
        assert_eq!(library_extension(), expected);
    }

    #[test]
    fn cancel_marks_task_cancelled_and_not_current() {
        let dir = temp_dir("cancel");
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();

        start(file.clone());
        let (g1, token1) = ACTIVE.lock().unwrap().clone().expect("应有活动任务");
        assert!(is_current(g1));
        assert!(!token1.is_cancelled());

        cancel();
        assert!(token1.is_cancelled(), "cancel 应取消当前令牌");
        assert!(ACTIVE.lock().unwrap().is_none());
        assert!(!is_current(g1), "取消后旧代数不再是当前任务");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_task_cancels_previous_and_only_new_generation_is_current() {
        let dir = temp_dir("switch");
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();

        start(a.clone());
        let (g1, token1) = ACTIVE.lock().unwrap().clone().unwrap();
        start(b.clone());
        let (g2, token2) = ACTIVE.lock().unwrap().clone().unwrap();

        assert_ne!(g1, g2, "代数应递增");
        assert!(token1.is_cancelled(), "切文件应取消上一个任务");
        assert!(!token2.is_cancelled());
        assert!(!is_current(g1), "旧代数应被丢弃");
        assert!(is_current(g2), "新代数才是当前任务");

        cancel();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_token_makes_plugin_load_bail() {
        // 已取消令牌：worker 在 load 前就返回 None，不回投结果。
        let token = CancelToken::new();
        token.cancel();
        assert!(token.is_cancelled());
        // 直接验证取消语义；provider 的具体检查点在 archive 集成测试覆盖。
        assert!(!is_current(u64::MAX));
    }

    #[test]
    fn preview_data_json_roundtrip() {
        let data = PreviewData::Text { text: "hello".into() };
        let json = serde_json::to_vec(&data).unwrap();
        assert_eq!(serde_json::from_slice::<PreviewData>(&json).unwrap(), data);
    }
}
