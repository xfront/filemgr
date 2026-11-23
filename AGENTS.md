# AGENTS.md

本文件给在本仓库工作的 AI 助手和开发者提供项目约定。修改代码前先读完“必须遵守的规矩”和“架构主线”。

## 1. 项目速览

`filemgr` 是一个基于 Rust / compose-rs 的 Win11 风格多标签文件管理器，目标是稳定、顺手、可预测。

- Edition 2024，要求 Rust 1.85+。
- 依赖来自 crates.io：`compose`（包名 `rustmp`）版本 `0.1.5`；控件只从 `compose::material::widgets` 取，不直接依赖 `rustmp-material`。同级 `compose-rs` 仓库是框架源码，核对 API 时可以参考，但构建本工程不需要改它。
- 平台依赖：Windows 用 `windows-sys`，Unix 用 `libc`，Linux 额外用 `arboard` 保活剪贴板，`valo` 用于装配应用本地字体集合。

常用命令：

```bash
cargo check --bin filemgr
cargo test --bin filemgr
cargo run --bin filemgr
cargo run --bin filemgr -- /path/to/folder
```

## 2. 必须遵守的规矩

### 2.1 MVI 单向数据流

```text
View(ui/) ──dispatch(Intent)──▶ store
                                 │ reduce(&mut Model, Intent) -> Vec<Effect>
                                 ▼
                              Model/reducer ──Effect──▶ 文件系统 / 窗口 / 后台线程
                                 ▲                         │
                                 └────── 回执 Intent ───────┘
```

三条铁律：

1. **UI 不许直接改状态**。想做什么就 `dispatch(Intent::…)`，视图只读 `state.rs` 的快照。
2. **reducer 是唯一改 `Model` 的地方**。它不碰文件系统、不碰窗口 API、不碰 compose 运行时；需要副作用就返回 `Effect`。
3. **Effect 执行时不许读 `Model`**。后台结果、定时器、对话框回执统一转成 `Intent` 从同一个门进来。

`Model::stamp` 由 `touch()` 递增；`store` 在一批意图跑完后只 `bump()` 一次通知视图重组。不要在别处散落 `bump()`。

### 2.2 状态放在全局惰性单元里，不再用 thread_local

`state.rs` 里的 `MainCell<T>` / `MainLazy<T>` 是全局状态容器，保留 `Cell` / `RefCell` 的短作用域重入借用语义：

- 生产构建中，`MainCell` 会记录首次访问线程，后续非同一线程访问直接断言失败；测试构建放宽，因为测试可能在不同线程上串行运行。
- 所有访问都假设发生在 UI 主线程。后台线程只使用 fs 模块的 `Mutex` 收件箱，绝不触碰 `MainCell`。
- 不要在代码里重新引入 `thread_local!`、`rt_local!` 或每线程缓存。

测试若会写全局模型、读全局配置或组合 UI，先拿 `crate::state::UI_TEST_LOCK`：

```rust
let _guard = crate::state::UI_TEST_LOCK.lock().unwrap();
```

### 2.3 锁的重入边界

现有设计依赖“锁的守卫只在最短语句内存活”：

- `dispatch` 队列化执行，`RUNNING` 为真时新意图只入队，不递归归约。
- `peek()` 闭包里可以再取 `CURRENT_TAB`；`t()` 里可以再取 `LANG`；这类嵌套靠不同短借用实现。
- 不要在持锁期间调用其它访问器、执行任意闭包、运行 effect 或 `post_to_main` 回调。
- compose 的 `post_to_main` 回调在主线程、运行时借用尚未建立时排空；后台线程只做 `push + post_to_main(|| {})` 唤醒，不要在锁内跑回调。

### 2.4 工具与风格

- 4 空格缩进；模块开头用 `//!` 写职责说明；大段用 `// ═══` 分隔。
- 注释和面向用户的文案以中文为主；英文词典在 `i18n.rs` 的 `EN_US` 表里。
- 不用 emoji。
- 新增公开行为时补单元测试；纯函数优先，涉及全局状态的测试用测试锁和唯一临时目录。

## 3. 目录结构

```text
src/
├── main.rs                 启动参数、文本输入路由、窗口配置
├── app.rs                  App::content：主题、浮层宿主、帧驱动、startup
├── fonts.rs                本地字体集合
├── state.rs                Model/Tab/配置快照 + MainCell/MainLazy + 全局状态访问器
├── i18n.rs                 内置词典、外部 ini、语言切换状态
├── fs/
│   ├── mod.rs              文件模块出口
│   ├── entry.rs            FsEntry、类型/图标/排序/匹配、owner 缓存
│   ├── format.rs           大小/时间格式化
│   ├── open_with.rs        系统关联程序与候选枚举
│   ├── ops.rs              复制/移动/删除/回收站/撤销栈
│   ├── places.rs           此电脑/回收站虚拟页、主页真实路径解析、快速访问
│   └── scan.rs             目录扫描、递归搜索、目录大小
├── mvi/
│   ├── mod.rs              MVI 说明与导出
│   ├── intent.rs           全部用户意图和后台回执
│   ├── reducer.rs          唯一改 Model 的地方
│   ├── effect.rs           副作用描述
│   └── store.rs            派发队列、效果执行、帧泵
└── ui/
    ├── mod.rs              UI 模块出口
    ├── shell.rs            标题栏、标签页、地址栏、工具栏、主题菜单
    ├── list.rs             详情/列表/大图标/中图标视图、点击、框选、拖放
    ├── input.rs            全局快捷键与原始鼠标事件路由
    ├── menu.rs             右键菜单/子菜单
    ├── dialogs.rs          属性、打开方式、冲突、永久删除、进度、Toast
    ├── preview.rs          预览窗格
    ├── icons.rs            矢量图标与路径字形
    ├── theme.rs            配色与强调色
    └── ctl.rs              控件小工具
```

## 4. 核心链路

### 4.1 目录加载

`Intent::Startup` / `Navigate` / `OpenInNewTab` → `reducer::fill()` → `Effect::ScanDirectory { token, tab, path, show_hidden }` → `scan::start_scan_at()` 后台线程 → `ScanMsg` → `Intent::ScanChunk` → `reducer::scan_chunk()`。

- 每个标签页有自己的 `token`，旧 token 的结果会被 reducer 丢弃。
- 隐藏项由 `m.show_hidden` 决定，扫描线程也会跳过。
- 主页标签就是真实个人目录（`places::home_path()`），走普通磁盘扫描，可粘贴/拖放/创建/向上；旧 `filemgr:home` 仅作地址别名兼容。此电脑与回收站仍是虚拟页，由 `places.rs` 直接生成条目。

### 4.2 搜索

`Intent::SearchRecursive` → `search_recursive()`：

- `owner` 是发起搜索的标签页 id，取消逻辑按标签页隔离：`scan::cancel_search(owner, token)` 不影响别的标签页。
- 搜索结果存进 `Tab.search`，但可见行走统一的 `view`：排序、分类筛选、过滤词都仍然生效。
- `Tab::row(i)` / `row_count()` 统一从 `view` 取，分别映射到搜索命中或目录条目。

### 4.3 传输、冲突与撤销

```text
Paste / DropItems
  -> PendingOp { kind, items, dest }
  -> Effect::CheckConflicts
  -> Intent::ConflictsChecked
  -> 无冲突: transfer(KeepBoth) / 有冲突: m.conflict 对话框
  -> Effect::Transfer
  -> ops::start_copy_at / start_move_at
  -> OpMsg::Progress / Finished
  -> Intent::TransferProgress / TransferFinished
  -> 进度、Toast、撤销栈、reload
```

关键点：

- 复制按 256 KiB 分块读写，每个 worker 每积累 4 MiB 回投一次 `OpMsg::Progress`，收尾再补一帧。并发消息可能乱序，reducer 用 `max` 保证进度只前进。
- 后台传输用 `compose::async_rt::spawn_blocking_cancellable`：返回的 `CancelToken` 按 id 登记，UI 按「中止」从 `Effect::CancelTransfer` 取控制柄；worker 每块都查令牌，中止时删半成品、不删源、不进撤销栈。不要自己用裸 `AtomicU64` 管理传输取消。
- 暂停/继续走同一个 `TransferControl` 的 `Condvar`：`PauseTransfer` 只把 worker 停在分块边界、保留已写出的半成品，`ResumeTransfer` 唤醒继续；暂停中的传输再点「中止」也要能立即唤醒退出。UI 控制按钮使用图标：播放=继续、双竖条=暂停、方块=中止；暂停态另显示「已暂停」文字状态，不再绘制按钮文字。
- 进度由独立的非模态浮层 `dialogs::progress_dialog()` 展示（不铺遮罩、不吞点击），列表底部细条同时保留；新增文案要走 `t()` 并补 `EN_US`。
- `ConflictPolicy`：`Skip`、`Overwrite`、`KeepBoth`。无冲突默认 `KeepBoth`。
- 规划阶段用 `reserved: HashSet<PathBuf>` 占用本批次目标名；不同源同名时第二个自动走「副本」名，不能让多个 worker 并发写同一个目标路径。
- `UndoStep::from_records()` 只按**实际且完整落地**的记录构造：目录子树任一文件失败都不登记，也不删源。
- 撤销/重做由 `Model::applying_step` 串行化；`ApplyStep` 回执前拒绝新的撤销/重做，失败时只把那一步移回原栈。
- `Copies` 撤销只删目标副本，绝不删源；剪切全部成功后清空 `m.clip`，部分成功时只剔除已移动的源，保留失败项供重试。粘贴前过滤失效源，并禁止把目录粘进自己的子树。
- `Overwrites` 会先把原目标备份到应用数据目录的 `Undo/`，撤销时还原备份；还原失败必须计入错误，备份失败要清掉半成品。
- 一次传输可能混合复制/移动/覆盖，用 `UndoStep::Batch` 组合；批量执行中途失败要逆序回滚已做子步。
- `m.conflict` 和 `m.progress` 各只有一个，`paste` / `conflicts_checked` / `transfer` / `step` 都要在占用时拒绝，不要覆盖正在进行的交互。
- 撤销/重做移动先 `rename`，失败则 copy+remove 跨卷回退，且目标已存在时改用唯一名字，不静默覆盖。
- `step()` 先挪栈再发效果；`step_applied` 失败时把该步挪回原栈，避免后续撤销跳过它。

### 4.4 拖放到文件夹

- 原始鼠标事件由 `ui::input::on_event` 先给 `shell::tab_mouse`，再给 `list::marquee_mouse`。
- `list.rs` 的 `ITEM_DRAG` 在 Press 时固化路径快照和修饰键；超过 8px 才成为拖拽。
- 落点用 `LazyListHandle::items_in_rect` 做点命中；指针离开列表时改查 `shell::sidebar_drop_target_at()`，由侧栏重组时登记的 `TREE_NODES` 命中左侧导航树目录。目标必须是真实文件夹且不能在源目录内部。
- 悬停目标写入 `DROP_TARGET`，详情行/网格格子的绘制回调直接读它画高亮框，不触发整树重组。
- 拖动时最后一个覆盖层节点会画跟随光标的图标残影和提示框：`移动/复制 N 项 [到 “目标文件夹”]`，文案模板在 `EN_US` 里；该节点必须单独 `invalidate_draw_node()`，父节点失效不会重画兄弟节点。
- `Overlay(key, open, …)` 的固定 key 必须全局唯一。`open=false` 会按 key 注销浮层；预览层曾与进度对话框共用 `0x464D_0003`，导致复制进度框刚注册就被关闭，只剩列表底部细条。
- 目标文件夹行/格子用 `primary_container` 填充 + `primary` 蓝框突出，效果对齐 Linux Mint/Nemo。
- Release 用最后一次 Move 的坐标（Release 坐标不可靠），发 `Intent::DropItems`；默认移动，`Ctrl` + 拖动复制。Press 时的全局修饰键可能慢一帧，Move 中持续刷新 `kind`，Release 前再按当前 Ctrl 确认一次，避免刚按 Ctrl 就拖时误判为移动。
- 拖完设置 `SUPPRESS`，避免引擎把松手当作一次普通点击去打开或改选区。

### 4.5 网格改名

- 改名态按**路径**存放（`Tab::renaming: Option<PathBuf>`），`Intent::CommitRename` 也带路径；后台扫描重排后仍改到原条目。
- 长名字用 `compose::material::widgets::BareTextFieldMultiline`：按输入框整宽贪心折行，每行水平居中，输入框自己画局部底色。
- 点击/拖拽定位光标必须换算到「折行 + 居中」后的行内字符索引，不能沿用单行输入框的横向映射。
- 改名框要和缩略图挂在**同一个** `with_content_scope(node, …)` 里，否则后一个作用域会清掉前一个的子节点；改名框最后创建以绘制在上层。
- `ctl::grab_field` 按 `text_value` 找输入框，不依赖它是第几个孩子。

### 4.6 剪贴板

普通平台继续用 `compose::platform::services::clipboard::set_text`。Linux 上 `arboard` 的 `Clipboard` 一旦 drop 就失去 selection owner，剪贴板管理器可能来不及读取，因此 `store::write_clipboard()` 在后台线程用 `SetExtLinux::wait_until` 保活约 1.2 秒，再通过 `post_to_main` 回投结果。

属性对话框的「完整路径」用框架的 `SelectableText`（只读字段：拖选/双击/Ctrl+C 复制，键盘输入被挡掉），不要退回普通 `Text`。

### 4.7 多语言

- 中文原文就是 key，例如 `t("新建文件夹")`；英文译文在 `i18n.rs` 的 `EN_US` 表里。
- 所有 UI 文案都应走 `t()`；新增文案必须同时往 `EN_US` 加条目，否则英文界面会漏译。
- `i18n::ensure_files()` 首次运行生成可编辑的 `zh_CN.ini` / `en_US.ini`；外部 ini 覆盖内置表，空值表示保留中文原文。
- 切换语言写配置并更新 `lang_state()`，由 `App::content()` 读一次触发整树重组。

### 4.8 跨平台约定

- 应用数据按平台约定：`LOCALAPPDATA`（Win）、`~/Library/Application Support`（macOS）、`XDG_DATA_HOME` 或 `~/.local/share`（Linux）；配置在 `app_data_dir()`，应用自己的回收索引在其 `Trash/` 子目录。
- 回收项按各系统约定放在**源路径同卷**的位置：Windows 用 `$Recycle.Bin/<SID>` 的 `$R`/`$I` 配对，macOS 用 `~/.Trash` 或卷根 `.Trashes/<uid>`，Linux 用 XDG `.Trash/<uid>` 或 `.Trash-<uid>` 的 `files/` + `info/*.trashinfo`。删除只做同卷 `rename`，跨卷直接报错，不要复制+删除。
- 回收站索引按**实际成功项**落盘：`restore_from_trash` / `empty_trash` / `delete_forever` 中途失败时，已成功的从索引移除，失败的保留，不能早退导致幽灵条目或无索引垃圾；错误信息要带已成功数量。索引用临时文件 + `.bak` 原子替换，主文件缺失时回退读备份；`delete_to_recycle_bin` 写索引失败时要回滚本次搬走的项，回滚不了才尽力写回索引并明确报错。裸文件名只在路径确实位于该记录的回收目录时才允许匹配。
- 回收站视图由应用索引驱动；元数据只是让系统文件管理器也能识别这些项。文案和文档仍称「应用内回收站」，别声称调用系统回收站 API。
- 地址栏支持 `~`、`~/…`、`$VAR`、`${VAR}`、`%VAR%` 与 `shell:trash` / 回收站；`shell:home` / `主页` 解析到真实个人目录。`state::is_virtual()` 只覆盖此电脑和回收站，不覆盖主页。
- 路径比较在 Windows/macOS 忽略大小写。
- Linux 卷枚举要覆盖 `/run/media/<user>/<label>`；Unix 根面包屑标签用 `MAIN_SEPARATOR_STR`。
- 外部进程统一返回 `std::io::Result`，由调用方提示失败；Windows 用 `explorer.exe`/`wt.exe`，macOS 用 `open`，Linux 用 `xdg-open`/终端候选。
- 命令行参数用 `args_os()`；字体目录、系统 API 与依赖都按 `cfg(target_os)` 拆分，新增平台分支时三平台都要有实现或明确降级。

## 5. 线程模型

| 位置 | 线程 | 通信方式 |
| --- | --- | --- |
| `ui/`、组合、事件回调、`store::run`、`post_to_main` 回调 | UI 主线程 | `dispatch` / `state.rs` 只读快照 |
| `fs/scan.rs` 扫描、搜索、目录大小 | `std::thread` | `INBOX: Mutex<Vec<ScanMsg>>` + `post_to_main(|| {})` 唤醒 |
| `fs/ops.rs` 复制/移动 | `std::thread` + scoped workers | `INBOX: Mutex<Vec<OpMsg>>` + 唤醒 |
| `store::write_clipboard` | Linux 后台线程 | 完成后 `post_to_main` 回投 `ExternalDone` |
| `fs/entry.rs` 的 `OWNER_CACHE` | 多线程共享 | `LazyLock<Mutex<HashMap<u32, String>>>` |

新增后台任务时沿用这个模式：定义消息枚举、模块内 `Mutex<Vec<Msg>>`、`push` 在后台线程调用并在锁外唤醒、`drain` 只在主线程 `mvi::pump` 调用。

`store::run` 里禁止同步跑任何可能超过一帧的文件/进程操作：删除、还原、清空回收站、撤销/重做、外部程序、候选枚举全部用 `async_rt::spawn_blocking` 丢到阻塞池，结果回投成 Intent。`rename` / `create` 这类单次系统调用可以留在 UI 线程。

## 6. 常见修改配方

### 新增一个用户动作

1. 在 `mvi/intent.rs` 加 `Intent` 变体，payload 尽量是路径/Id 等快照。
2. 在 `mvi/reducer.rs` 的 `reduce()` 加分派入口并写处理函数；只改 `Model` + 返回 `Effect`。
3. 若需要新副作用，在 `mvi/effect.rs` 加变体，在 `store::run()` 里执行，结果转成 `Intent`。
4. 在 UI 里 `dispatch(Intent::…)`，不要写模型。
5. 加 reducer 单元测试。

### 新增一个后台结果

1. 在对应 fs 模块定义 `Msg` 和 `INBOX`，实现 `push` / `drain`。
2. 后台线程只做计算 + `push` + `post_to_main(|| {})`。
3. 在 `mvi/pump()` 里 `drain()` 并转成 `Intent`。
4. 在 `Intent -> From<Msg>` 里写映射，在 reducer 里处理结果。

### 新增视图交互（拖拽、框选等）

- 坐标换算沿用 `win_w / viewport_size()` 的比例；`RawEvent` 给的是物理像素。
- 不要吞掉 `Release`，否则引擎收不到 pointer up；用 `SUPPRESS` 抑制拖后点击。
- 命中行/格子用 `active_lazy()` 的 `items_in_rect`，给点一个极小正矩形。
- `LazyGrid` 按整格宽/整格高命中，网格里视觉上的空白也落在某个条目上；Press 时要再用图标/文件名矩形判定内容命中，空白作为 `ANCHOR` 框选起点，否则一按下就进入条目拖放，永远拉不出多选。
- 空白单击在 Release 收口：没形成 `BAND` 就取消改名或 `ClearSelection`，同时置 `SUPPRESS` 吞掉随后派给格子的 click；`handle_file_click` 的 `take_suppress()` 必须早于改名提交。
- 模态/菜单/地址栏编辑时 raw 手势让位；行内改名例外，否则空白单击到不了 raw 层。改名框几何统一由 `grid_rename_box` 提供，命中判定要覆盖输入框下半部。
- 所有对话框都用 compose 的 `Dialog`（`compose::material::widgets::DialogEx as Dialog`）承载，不再自己用 `Overlay + Clickable + Canvas` 画遮罩。框架的 `DialogEx` 支持状态驱动 `open`、遮罩点击回调、`scrim=false` 非模态浮层和调用方卡片 modifier，卡片自身吞掉空白点击。「复选框 + 文案」也必须共用一个可点击区。
- `keep_focus_visible` 只在 `Model::focus_scroll`（键盘导航）为真时滚进视口；鼠标点选的行本来就在眼前，别让自动滚动把它往上拽一页。

### 新增键盘快捷键

- 快捷键统一在 `raw_input` 层用 `RawEvent::Key` 拦截；修饰键读事件自带的 `ctrl/shift/alt/meta`，不要用 `mods()` 的全局缓存——它可能比 `ModifiersChanged` 慢一帧。
- 首字母跳转只接受单字符键。像 `"ControlLeft"` 这样的命名键不能读首字符当成字母，否则单按 Ctrl 会跳到以 C 开头的项（大图标视图里尤其明显）。

### 新增翻译

1. 用 `t("中文原文")` 包住 UI 文案。
2. 在 `i18n.rs` 的 `EN_US` 加 `("中文原文", "English")`。
3. 已有用户 ini 不会被覆盖；必要时说明用户需更新外部文件。

## 7. 测试约定

```bash
cargo test --bin filemgr
```

- 测试模块就近放在源文件底部 `#[cfg(test)] mod tests`。
- reducer 测试直接构造局部 `Model`，不依赖 UI。
- 涉及全局模型、配置、组合或绘制的测试拿 `state::UI_TEST_LOCK`。
- 文件操作测试用唯一临时目录，结束时 `remove_dir_all`；不要用固定路径。
- 不要依赖当前工作目录里的用户数据或语言 ini。

## 8. 不要做这些事

- 不要重新引入 `thread_local!` 或把 UI 状态塞进 compose 的线程局部容器。
- 不要在 reducer 里调用 `dispatch`、做文件 I/O、调用窗口 API 或 `mutable_state_of`。
- 不要在 `store::run()` 里读模型。
- 不要在持锁期间运行回调、组合闭包或 effect。
- 不要用 `m.clip` / `Intent::Paste` 实现拖放；拖放要带显式路径快照和目标目录。
- 不要把文件夹改名时自动补扩展名；只有非目录、非点文件且新名不含点时才补旧扩展名。
- 业务代码只从 `compose::material::widgets` 取控件；该路径由 `crates/rustmp` 门面转发，不要再直接依赖 `compose-material` crate。
- 不要用 `#[path]` 把控件源码挂进核心 crate；门面 crate 解决命名空间即可。
- 不要修改 `compose-rs` 或 crates.io 依赖源码来修本应用的问题，除非任务明确针对框架本身。
- 不要删除或改写 `.codebuddy/` 目录；它保存项目相关数据，不是临时缓存。

发布流水线在 `.github/workflows/release.yml`：Linux 产出 `.deb` + `.tar.gz`，macOS 产出 x86_64/arm64 未签名 `.dmg`，Windows 产出 WiX v3 的 x64 per-machine `.msi`（Program Files，需管理员权限）+ 便携 `.zip`。只有 `v*` 标签会创建 Release；安装包模板放在 `packaging/`。应用图标源为 `packaging/icons/generate.py`，生成的 PNG/ICO/ICNS 分别用于 Linux 桌面入口、Windows EXE/MSI/快捷方式和 macOS `.app`。Linux 启动时 `fs::icon::ensure_desktop_entry()` 会把桌面入口和 512 图标写入用户数据目录，`StartupWMClass=filemgr` 与 winit 默认的 X11 `WM_CLASS` 对应，避免任务栏显示齿轮占位符。

## 9. 验证清单

提交前至少确认：

- `cargo check --bin filemgr` 无错误、无新增警告。
- `cargo test --bin filemgr` 全部通过。
- 涉及平台分支时，`cargo check --target x86_64-pc-windows-gnu --bin filemgr`（若目标已安装）也要通过；macOS 分支至少做静态核对。
- 新增文案在英文界面有映射。
- 新增后台线程不会触碰 `MainCell`，且 `drain()` 只在主线程调用。
- 新增交互不会留下拖拽/焦点/框选状态残留，Release 能正常放行。
- 与冲突、进度、撤销相关的改动用临时目录测试覆盖。
