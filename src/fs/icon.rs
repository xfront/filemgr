//! 应用身份：在 Linux 上把桌面入口与图标安装到用户数据目录，便于窗口管理器显示正确图标。

#[cfg(target_os = "linux")]
use std::path::PathBuf;

#[cfg(target_os = "linux")]
const DESKTOP: &str = include_str!("../../packaging/linux/filemgr.desktop");
#[cfg(target_os = "linux")]
const PNG: &[u8] = include_bytes!("../../packaging/icons/filemgr_512.png");

/// winit 的 X11 `WM_CLASS` 默认取可执行文件名 `filemgr`；桌面入口用 `StartupWMClass`
/// 对应它，GNOME/KDE 才能把任务栏图标和窗口关联起来。
#[cfg(target_os = "linux")]
pub fn ensure_desktop_entry() {
    let Some(data_home) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
    else {
        return;
    };
    ensure_desktop_entry_in(&data_home);
}

#[cfg(target_os = "linux")]
fn ensure_desktop_entry_in(data_home: &std::path::Path) {
    let app_dir = data_home.join("applications");
    let icon_dir = data_home.join("icons/hicolor/512x512/apps");
    let desktop = app_dir.join("filemgr.desktop");
    let icon = icon_dir.join("filemgr.png");

    if std::fs::create_dir_all(&app_dir).is_err() || std::fs::create_dir_all(&icon_dir).is_err() {
        return;
    }
    if !desktop.exists() {
        let _ = std::fs::write(&desktop, DESKTOP);
    }
    if !icon.exists() || std::fs::metadata(&icon).map(|m| m.len()).unwrap_or(0) != PNG.len() as u64 {
        let _ = std::fs::write(&icon, PNG);
    }
    // 有些桌面环境需要刷新缓存；工具不存在时忽略，图标文件本身已经就位。
    let _ = std::process::Command::new("update-desktop-database")
        .arg(&app_dir)
        .status();
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_desktop_entry() {}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn ensure_desktop_entry_installs_desktop_file_and_icon() {
        let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "filemgr-icon-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        ensure_desktop_entry_in(&root);

        let desktop = root.join("applications/filemgr.desktop");
        let icon = root.join("icons/hicolor/512x512/apps/filemgr.png");
        let desktop_text = std::fs::read_to_string(&desktop).unwrap();
        assert!(desktop_text.contains("Icon=filemgr"));
        assert!(desktop_text.contains("StartupWMClass=filemgr"));
        assert_eq!(std::fs::read(&icon).unwrap(), PNG);

        std::fs::remove_dir_all(root).unwrap();
    }
}
