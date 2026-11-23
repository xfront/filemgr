#[cfg(windows)]
fn main() {
    let mut res = winres::WindowsResource::new();
    res.set_icon("packaging/icons/filemgr.ico");
    if let Err(e) = res.compile() {
        panic!("嵌入 Windows 应用图标失败: {e}");
    }
}

#[cfg(not(windows))]
fn main() {}
