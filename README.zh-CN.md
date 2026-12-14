# filemgr

[English](README.md)

`filemgr` 是一个基于 Rust 与同级 `rustmp` 的 Win11 风格多标签文件管理器。它追求稳定、顺手和可预期的交互，所有界面状态集中在模型中管理，副作用通过 effect 显式传递。

### 功能特性

- 多标签浏览：标签可拖拽，每个标签独立保存状态，支持前进/后退历史
- 主页、快速访问、最近访问、此电脑与磁盘卷
- 详细信息、列表、大图标、中图标视图；支持排序、筛选和显示隐藏文件
- 预览窗格、快速预览（`Space`）和完整的属性对话框
- 复制 / 剪切 / 粘贴、重命名（网格视图长名字自动折行并居中）、新建文件夹 / 文本文档、撤销 / 重做、应用内回收站与还原
- 视图内拖放：拖到文件夹或左侧导航树目录上移动，`Ctrl` + 拖动复制；带目标高亮、光标图标和提示，支持多选一起拖
- 搜索、递归搜索（`F3`）和首字母跳转
- “打开方式”对话框：系统默认程序、已保存默认、按 MIME 相关性排序、应用搜索
- 右键“校验和”子菜单：批量计算所选文件的 MD5 / SHA-256 摘要
- 浅色 / 深色主题、强调色、液态玻璃效果，以及可编辑的 `zh_CN` / `en_US` 语言文件
- Windows / Linux 使用自绘无边框窗口；macOS 保留系统标题栏
- 系统托盘：左键恢复窗口，菜单支持显示 / 隐藏 / 退出

### 界面预览

<p align="center">
  <img src="screen/img.png" alt="大图标视图与液态玻璃主题" width="800">
</p>

<p align="center">
  <img src="screen/img_1.png" alt="右键菜单与“打开方式”子菜单" width="800">
</p>

### 环境要求

- Rust 1.85+（edition 2024）
- 界面基于同级 `../rustmp` 工作区：控件来自 rustmp-material3，复合控件来自 rustmp-extra，窗口外壳来自 rustmp-desktop；其余依赖从 crates.io 获取。

### 平台说明

- Windows / Linux / macOS 均按系统约定放置配置与回收站数据；回收站是应用内实现，不与系统回收站互通。
- 地址栏支持 `~`、`~/…`、`$VAR`、`${VAR}` 与 `%VAR%`，路径比较在 Windows/macOS 忽略大小写。
- Linux 同时支持 X11 / Wayland 剪贴板，并覆盖 `/media`、`/run/media/<用户>/<卷标>`、`/mnt`、`/Volumes` 挂载点。

### 构建与运行

```bash
cd filemgr
cargo run --bin filemgr
```

直接打开某个文件夹：

```bash
cargo run --bin filemgr -- /path/to/folder
```

运行测试：

```bash
cargo test --bin filemgr
```

### 发布安装包

`.github/workflows/release.yml` 会自动编译并打包三个平台：

| 平台 | 产物 |
| --- | --- |
| Linux | amd64 的 `.deb`，以及通用 `.tar.gz` |
| macOS | x86_64 与 Apple Silicon 的未签名 `.dmg` |
| Windows | x64 系统级 `.msi`（安装到 Program Files，需管理员权限），以及便携版 `.zip` |

推送 `v*` 标签会触发工作流并把安装包上传到 GitHub Release；推送到 `main`、Pull Request 和手动触发只会上传 Actions 产物，不会创建 Release。

应用图标由 `packaging/icons/generate.py` 生成；仓库内已包含 PNG / ICO / ICNS 产物，分别用于 Linux、Windows 和 macOS 安装包。

### 架构说明

应用采用轻量的 MVI 循环：

```text
Intent -> reducer -> Model + Effect -> store -> UI
```

- `src/mvi/intent.rs` — 所有用户意图
- `src/mvi/reducer.rs` — 纯状态迁移与回归测试
- `src/mvi/effect.rs` / `src/mvi/store.rs` — 扫描、文件操作等副作用
- `src/state.rs` — 中心 `Model` 与供 UI 使用的只读快照
- `src/ui/` — 外壳、列表、菜单、对话框、预览和输入处理
- `src/fs/` — 扫描、位置、文件操作、格式化和“打开方式”发现

菜单、对话框、预览和隐藏文件等全局界面状态均由模型驱动；后台任务通过 effect 显式传递。

### 快捷键

macOS 上 `Command` 等同于 `Ctrl`。

| 快捷键 | 功能 |
| --- | --- |
| `Ctrl+T` / `Ctrl+W` | 新建标签页 / 关闭标签页 |
| `Ctrl+Shift+N` | 新建文件夹 |
| `Ctrl+L` / `Ctrl+D` | 聚焦地址栏 |
| `Ctrl+F` | 聚焦搜索框 |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 复制 / 剪切 / 粘贴 |
| `Ctrl+Z` / `Ctrl+Y` | 撤销 / 重做 |
| `Ctrl+A` / `Ctrl+I` | 全选 / 反选 |
| `Ctrl+R` / `Ctrl+P` / `Ctrl+E` | 刷新 / 预览窗格 / 深色主题 |
| `Ctrl+0` | 切换到详细信息视图 |
| `Ctrl+Backspace` | 返回上一级 |
| `Alt+Left` / `Alt+Right` | 后退 / 前进 |
| `Alt+Up` / `Alt+Down` | 上一级 / 打开选中项 |
| `Alt+Enter` | 属性 |
| `Alt+1`–`Alt+4` | 切换标签页 |
| `F2` / `F3` / `F5` / `F6` / `F9` | 重命名 / 递归搜索 / 刷新 / 隐藏文件 / 属性 |
| `Space` / `Enter` | 快速预览 / 打开 |
| `Delete` / `Shift+Delete` | 删除 / 永久删除 |
| `Esc` | 逐层关闭 |
| 方向键 / `Home` / `End` | 移动焦点 |
| 字母和数字 | 首字母跳转 |

### 语言

界面内置中文和英文。首次运行会在应用数据目录生成可编辑的 `zh_CN.ini` 与 `en_US.ini`，当前语言保存在 `lang` 配置项中。

### 许可

MIT，详见 [LICENSE](LICENSE)。
