//! 轻量多语言：外部 `lang/<locale>.ini`，内置中文原文兜底。
//!
//! INI 每行 `原文=译文`，`#` / `;` 开头为注释。未命中的键返回原文本身，
//! 所以边缘文案即使没翻译也不会变成乱码。语言由外部配置 `lang` 决定。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use rustmp::runtime::prelude::{MutableState, mutableStateOf};

use crate::state::MainLazy;

static LANG: MainLazy<RefCell<String>> = MainLazy::new(|| RefCell::new(String::new()));
static DICT: MainLazy<RefCell<HashMap<String, String>>> = MainLazy::new(|| RefCell::new(HashMap::new()));
static REV: MainLazy<RefCell<Option<MutableState<String>>>> =
    MainLazy::new(|| RefCell::new(None));

/// 内置英文表：键就是界面里的中文原文。
const EN_US: &[(&str, &str)] = &[
    ("主页", "Home"),
    ("回收站", "Recycle Bin"),
    ("快速访问", "Quick access"),
    ("最近访问", "Recent locations"),
    ("此电脑", "This PC"),
    ("新建", "New"),
    ("剪切", "Cut"),
    ("复制", "Copy"),
    ("复制到…", "Copy to…"),
    ("选择目标目录", "Choose destination folder"),
    ("正在复制", "Copying"),
    ("正在移动", "Moving"),
    ("暂停", "Pause"),
    ("继续", "Resume"),
    ("中止", "Stop"),
    ("已暂停", "Paused"),
    ("已取消复制/移动，已完成的项保留", "Cancelled; completed items were kept"),
    ("%s / %s", "%s / %s"),
    ("粘贴", "Paste"),
    ("删除", "Delete"),
    ("还原", "Restore"),
    ("永久删除", "Delete permanently"),
    ("清空回收站", "Empty Recycle Bin"),
    ("重命名", "Rename"),
    ("共享", "Share"),
    ("排序", "Sort"),
    ("查看", "View"),
    ("筛选器", "Filter"),
    ("详细信息", "Details"),
    ("大图标", "Large icons"),
    ("中图标", "Medium icons"),
    ("列表", "List"),
    ("主题", "Theme"),
    ("浅色", "Light"),
    ("深色", "Dark"),
    ("液态玻璃", "Liquid glass"),
    ("新建标签页", "New tab"),
    ("关闭标签页", "Close tab"),
    ("关闭其他标签页", "Close other tabs"),
    ("名称", "Name"),
    ("修改日期", "Date modified"),
    ("类型", "Type"),
    ("权限", "Permissions"),
    ("所有者", "Owner"),
    ("大小", "Size"),
    ("打开", "Open"),
    ("打开方式", "Open with"),
    ("选择其他应用…", "Choose another app…"),
    ("搜索应用", "Search apps"),
    ("地址", "Address"),
    ("输入路径", "Enter a path"),
    ("前往", "Go"),
    ("未找到应用", "No apps found"),
    ("系统默认程序", "System default app"),
    ("选择用于", "Choose an app for"),
    ("个文件", "files"),
    ("设为默认", "Set as default"),
    ("设为默认（同类文件）", "Set as default (same file type only)"),
    ("当前默认", "Current default"),
    ("请先选择文件", "Select a file first"),
    ("在新建标签中打开", "Open in new tab"),
    ("在新标签中打开", "Open in new tab"),
    ("刷新", "Refresh"),
    ("撤销", "Undo"),
    ("重做", "Redo"),
    ("全选", "Select all"),
    ("反选", "Invert selection"),
    ("在文件资源管理器中显示", "Show in File Explorer"),
    ("在终端中打开", "Open in terminal"),
    ("复制文件路径", "Copy file path"),
    ("属性", "Properties"),
    ("快速预览", "Quick preview"),
    ("计算大小", "Calculate size"),
    ("校验和", "Checksum"),
    ("计算失败", "Failed to calculate"),
    ("复制全部", "Copy all"),
    ("关闭", "Close"),
    ("打开文件位置", "Open file location"),
    ("新建文件夹", "New folder"),
    ("新建文本文档", "New Text Document"),
    ("显示隐藏的项目", "Show hidden items"),
    ("文件属性", "File properties"),
    ("文件夹属性", "Folder properties"),
    ("位置", "Location"),
    ("创建时间", "Created"),
    ("修改时间", "Modified"),
    ("访问时间", "Accessed"),
    ("完整路径", "Full path"),
    ("卷", "Volume"),
    ("只读", "Read-only"),
    ("隐藏", "Hidden"),
    ("系统", "System"),
    ("压缩", "Compressed"),
    ("加密", "Encrypted"),
    ("确定", "OK"),
    ("取消", "Cancel"),
    ("应用", "Apply"),
    ("升序", "Ascending"),
    ("降序", "Descending"),
    ("递增", "Ascending"),
    ("递减", "Descending"),
    ("文件夹优先", "Folders first"),
    ("文件夹置顶", "Folders first"),
    ("文本文档", "Text Document"),
    ("预览窗格", "Preview pane"),
    ("深色主题", "Dark theme"),
    ("全部", "All"),
    ("文档", "Documents"),
    ("图片", "Pictures"),
    ("音乐", "Music"),
    ("隐藏的项目", "Hidden items"),
    ("音频", "Music"),
    ("视频", "Videos"),
    ("压缩包", "Archives"),
    ("代码", "Code"),
    ("其他", "Other"),
    ("常规", "General"),
    ("可写", "Writable"),
    ("已选中", "selected"),
    ("创建", "Created"),
    ("已复制", "Copied"),
    ("已移动", "Moved"),
    ("已删除", "Deleted"),
    ("文件夹", "Folder"),
    ("移动 %s 项到 “%s”", "Move %s items to “%s”"),
    ("复制 %s 项到 “%s”", "Copy %s items to “%s”"),
    ("移动 %s 项", "Move %s items"),
    ("复制 %s 项", "Copy %s items"),
    ("简体中文", "Chinese (Simplified)"),
    ("English", "English"),
    ("在文件资源管理器中打开", "Open in File Explorer"),
    ("复制路径", "Copy path"),
    ("跳过", "Skip"),
    ("覆盖", "Overwrite"),
    ("保留两者", "Keep both"),
    ("目标中存在具有相同名称的项目", "Items with the same name already exist"),
    ("项冲突。选择将应用于所有冲突项。", "conflicts. Apply this choice to all conflicts."),
    ("以及另外", "and"),
    ("项", "more"),
    ("是否要永久删除这", "Permanently delete"),
    ("个项目？", "items?"),
    ("个项目", "items"),
    ("项目不进入回收站，删除后无法恢复。", "These items will not go to the Recycle Bin and cannot be restored."),
    ("文件冲突", "File Conflict"),
    ("替换", "Replace"),
    ("文件？", "file?"),
    ("中已经存在一个同名的文件", " already contains a file with the same name"),
    ("若替换它，将覆盖其内容。", "Replacing it will overwrite its contents."),
    ("原文件", "Original file"),
    ("替换为", "Replace with"),
    ("大小", "Size"),
    ("上次修改：", "Last modified: "),
    ("为目标选择一个新名称(S)", "Choose a new name for the destination(S)"),
    ("重置", "Reset"),
    ("将此操作应用到所有文件", "Apply this operation to all files"),
    ("取消(C)", "Cancel(C)"),
    ("跳过(S)", "Skip(S)"),
    ("就地复制(U)", "Copy in place(U)"),
    ("目标文件夹", "Destination folder"),
    ("基本信息", "General"),
    ("详细信息", "Details"),
    ("卷信息", "Volume"),
    ("复制路径", "Copy path"),
    ("正在计算…", "Calculating…"),
    ("压缩包内容", "Archive contents"),
    ("正在解析压缩包…", "Reading archive…"),
    ("压缩包超过 512MB，未预览内容", "Archive over 512 MB; preview skipped"),
    ("暂不支持该压缩包预览", "Archive preview is not supported"),
    ("暂不支持从该压缩包复制文件", "Copying files out of this archive is not supported"),
    ("未在压缩包中找到选中的条目", "Selected entries were not found in the archive"),
    ("没有可复制的条目", "Nothing to copy"),
    ("仅显示前 20000 项", "Showing first 20000 entries"),
    ("仅显示前 200 项", "Showing first 200 entries"),
    ("未找到可用的 7z 工具", "No usable 7z tool found"),
    ("不是有效的 ar 归档", "Not a valid ar archive"),
    ("ar 头损坏", "Corrupt ar header"),
    ("ar 成员长度无效", "Invalid ar member size"),
    ("ar 归档中未找到 data.tar", "No data.tar found in ar archive"),
    ("ar 成员过大", "ar member too large"),
    ("ar 归档格式错误", "Invalid ar archive format"),
    ("正在生成预览…", "Generating preview…"),
    ("名称不能为空", "Name cannot be empty"),
    ("名称不能首尾带空格", "Name cannot start or end with spaces"),
    ("名称包含非法字符", "Name contains invalid characters"),
    ("名称不能包含路径", "Name cannot contain a path"),
    ("已存在同名项目", "An item with this name already exists"),
    ("（文件较大，仅显示前 4 MB）", "(File is large; showing the first 4 MB only)"),
    ("剩余", "Remaining"),
    ("包含", "Contains"),
    ("个文件", "files"),
    ("项目数", "Items"),
    ("此操作不可撤销。", "This action cannot be undone."),
    ("确定要清空回收站吗？", "Empty the Recycle Bin?"),
    ("清空", "Empty"),
];

fn lang_dir() -> PathBuf {
    crate::fs::ops::user_data_dir().join("lang")
}

pub fn current_lang() -> String {
    LANG.with(|l| {
        // 同 `t()`：全局 RefCell 并发访问用 try_borrow，抢不到就退回默认语言。
        let empty = l.try_borrow().map(|v| v.is_empty()).unwrap_or(false);
        if empty {
            let saved = crate::state::config_get("lang").unwrap_or_else(|| "zh_CN".into());
            if let Ok(mut l) = l.try_borrow_mut() {
                *l = saved;
            }
        }
        l.try_borrow()
            .map(|v| v.clone())
            .unwrap_or_else(|_| "zh_CN".to_string())
    })
}

/// 语言状态：在 `App::content()` 里读一次，切换语言即可整树重组。
pub fn lang_state() -> MutableState<String> {
    REV.with(|r| {
        if r.borrow().is_none() {
            *r.borrow_mut() = Some(mutableStateOf(current_lang()));
        }
        r.borrow().clone().unwrap()
    })
}

pub fn set_lang(lang: &str) {
    LANG.with(|l| *l.borrow_mut() = lang.to_string());
    DICT.with(|d| d.borrow_mut().clear());
    crate::state::config_set("lang", lang);
    lang_state().set(lang.to_string());
}

fn load_dict(lang: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if lang != "zh_CN" {
        for (key, value) in EN_US {
            out.insert((*key).to_string(), (*value).to_string());
        }
    }
    let Ok(text) = std::fs::read_to_string(lang_dir().join(format!("{lang}.ini"))) else {
        return out;
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with(';')
            || line.starts_with('[')
        {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let (key, value) = (key.trim(), value.trim());
            // 空值表示「保持中文原文」，不要把它当成译文塞进字典。
            if !key.is_empty() && !value.is_empty() {
                out.insert(key.to_string(), value.to_string());
            }
        }
    }
    out
}

/// 首次运行写出可编辑的语言文件（已存在则不覆盖用户的修改）。
pub fn ensure_files() {
    let dir = lang_dir();
    let _ = std::fs::create_dir_all(&dir);
    let zh = dir.join("zh_CN.ini");
    if !zh.exists() {
        let mut text = String::from("# 中文（原文即为界面文案，按需修改右侧即可）\n");
        for (key, _) in EN_US {
            text.push_str(key);
            text.push_str("=\n");
        }
        let _ = std::fs::write(zh, text);
    }
    let en = dir.join("en_US.ini");
    if !en.exists() {
        let mut text = String::from("# English\n");
        for (key, value) in EN_US {
            text.push_str(key);
            text.push('=');
            text.push_str(value);
            text.push('\n');
        }
        let _ = std::fs::write(en, text);
    }
}

/// 取译文；未命中时返回原文。
///
/// 词典是全局 `RefCell`：并行测试里多个线程可能同时要它。这里读写都用
/// `try_borrow`，抢不到就退到内置表，不 panic（词典只在首次访问时加载）。
pub fn t(key: &str) -> String {
    DICT.with(|d| {
        let empty = d.try_borrow().map(|v| v.is_empty()).unwrap_or(false);
        if empty {
            let loaded = load_dict(&current_lang());
            if let Ok(mut d) = d.try_borrow_mut() {
                *d = loaded;
            }
        }
        match d.try_borrow() {
            Ok(d) => d.get(key).cloned().unwrap_or_else(|| key.to_string()),
            Err(_) => builtin_translation(key)
                .unwrap_or(key)
                .to_string(),
        }
    })
}

/// 内置英文表里的译文：词典正被别的线程加载时的兜底。
fn builtin_translation(key: &str) -> Option<&'static str> {
    EN_US.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}
