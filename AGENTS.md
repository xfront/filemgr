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
│   ├── archive.rs          压缩包目录树预览（后台枚举 ZIP/TAR）+ 解出选中条目
│   ├── deb_icon.rs         从 .deb 包内提取应用图标（desktop 的 Icon= → PNG/ICO）
├── entry.rs            FsEntry、类型/图标/排序/匹配、owner 缓存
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
- 后台传输仍用 `compose::async_rt::spawn_blocking_cancellable`：返回的 `CancelToken` 按 id 登记，UI 按「中止」从 `Effect::CancelTransfer` 取控制柄；worker 每块都查令牌，中止时删半成品、不删源、不进撤销栈。不要自己用裸 `AtomicU64` 管理传输取消。传输与下面两类预览/图标任务的区别：传输要暂停/继续条件变量与细粒度块进度，沿用 compose 原语；**纯 CPU/IO 密集且无需暂停的批量任务走 `fs::spawn_bg*` 的 Rayon 池**（见下）。
- 暂停/继续走同一个 `TransferControl` 的 `Condvar`：`PauseTransfer` 只把 worker 停在分块边界、保留已写出的半成品，`ResumeTransfer` 唤醒继续；暂停中的传输再点「中止」也要能立即唤醒退出。UI 控制按钮使用图标：播放=继续、双竖条=暂停、方块=中止；暂停态另显示「已暂停」文字状态，不再绘制按钮文字。
- 进度由模态对话框 `dialogs::progress_dialog()` 展示，标题栏关闭等同「中止」并回投 `CancelTransfer`；列表底部细条同时保留。小文件可能一帧内传完，`transfer_finished` 用 `Effect::DeferTransferFinished` 把同一回执延后，保证进度框至少可见 `MIN_PROGRESS_VISIBLE_MS`；用户主动中止不等待。新增文案要走 `t()` 并补 `EN_US`。
- `ConflictPolicy`：`Skip`、`Overwrite`、`KeepBoth`、`CustomName`。无冲突默认 `KeepBoth`。冲突框输入新名字时，若目标目录当前不存在同名项，主按钮显示「重命名」，`CustomName` 按输入名精确落地；若同名项已存在，主按钮显示「替换」，先备份原目标再覆盖。同批次撞名仍自动避让。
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
- 桌面端三个对话框的展示约定：属性页分「基本信息 / 详细信息 / 卷信息」分组，大图标，目录显示「包含 N 个文件」（统计封顶 20000 时注明），底部有「复制路径」和「确定」；冲突页显示完整源/目标路径和「第 i/n 项」批次进度，两侧图标按类型区分；进度页显示速度/剩余时间（`total=0` 时显示「正在计算…」），控制按钮仍用图标（播放/暂停/方块），不用文字。
- `Overlay(key, open, …)` 的固定 key 必须全局唯一，且**每帧都要调用**（关闭时传 `false`），框架靠这次调用按 key 注销浮层。不能只在打开时组合：菜单二级浮层曾因 `if sub_open { Overlay(..., true) }` 导致关闭后旧节点残留，盖住打开方式对话框。预览层曾与进度对话框共用 `0x464D_0003`，也会互相注销。
- 目标文件夹行/格子用 `primary_container` 填充 + `primary` 蓝框突出，效果对齐 Linux Mint/Nemo。
- Release 用最后一次 Move 的坐标（Release 坐标不可靠），发 `Intent::DropItems`；默认移动，`Ctrl` + 拖动复制。Press 时的全局修饰键可能慢一帧，Move 中持续刷新 `kind`，Release 前再按当前 Ctrl 确认一次，避免刚按 Ctrl 就拖时误判为移动。
- 拖完设置 `SUPPRESS`，避免引擎把松手当作一次普通点击去打开或改选区。

### 4.4.1 可拖动分割（SplitRow）

- 主体侧栏 / 列表 / 预览用框架 `compose::material::widgets::SplitRow`，分隔条可拖动改比例；初始比例按常见窗口宽换算，不再有固定像素宽度常量。分隔条**视觉是 1px 细线**（draw 里 `fill_rect` 居中 1px），但节点布局仍保留 6px 命中区便于拖动——不要把节点本身缩到 1px，否则点不中。
- 框架 `SplitRow` 的 `split_grab` 必须用父容器**绝对矩形**（`node_abs_rect`）换算全局指针，不能用父节点局部坐标，否则嵌进标签页容器后拖动比例错乱。取父节点 ref 后要先退出 `with_runtime` 借用再算矩形，避免 `RefCell` 重入。
- 内核 `pointer_move` 里比例拖拽（`drag_move_global`）必须先于 `dispatch_pointer_move`：分隔条按住后指针移入文件列表等带 `pointer_input` 的区域时，若先派发 pointer_input 会被它抢走 Move，表现为「拖不动」。滚动条拖拽同理已有先例。
- 框架 `SplitRow` / `SplitColumn` 不用 overlay content 注册左右内容，直接在 Box 里调用闭包（`Rc` 包装满足 `Fn`）：overlay 在嵌套/重组时首帧可能未注册，导致初始布局错乱、点击一下才正常，还会干扰分隔条命中。
- 框架 `dispatch_scrollbar_down` 的滚动条命中区向右外扩 32px，会盖住紧邻滚动容器的分隔条；命中链上若有 `on_press`（分隔条/滑杆），滚动条必须让位，否则侧栏一出现滚动条分隔条就拖不动。
- 分割面板内部内容不能依赖固定宽度：侧栏树行、预览路径、压缩包树文件名用 `ui::ctl::clip_text_flex` 按布局实际宽度省略；网格列数用 `ui::list::grid_cols` 读取列表实际宽度（`pane_width`），首次组合才按初始比例估算。`pane_width` 必须过滤首帧未布局的 0 宽度和视图切换残留的窄 handle（列表区不可能窄于视口 30%），fallback 也要给下限，否则网格首帧会退化成 1 列、要点一下才恢复。重组瞬间上一帧节点矩形可能已失效：此时必须沿用 `LAST_PANE_WIDTH` 缓存的真实宽度，不能退回按初始比例（侧栏 17% / 预览 30%）估算——用户拖过 splitter 后两者不符，同一块区域会在 10 列和 11 列之间跳。

### 4.5 网格改名

- 改名态按**路径**存放（`Tab::renaming: Option<PathBuf>`），`Intent::CommitRename` 也带路径；后台扫描重排后仍改到原条目。
- 长名字用 `compose::material::widgets::BareTextFieldMultiline`：按输入框整宽贪心折行，每行水平居中，输入框自己画局部底色。
- 点击/拖拽定位光标必须换算到「折行 + 居中」后的行内字符索引，不能沿用单行输入框的横向映射。
- 改名框要和缩略图挂在**同一个** `with_content_scope(node, …)` 里，否则后一个作用域会清掉前一个的子节点；改名框最后创建以绘制在上层。
- `ctl::grab_field` 按 `text_value` 找输入框，不依赖它是第几个孩子。

### 4.6 剪贴板

普通平台继续用 `compose::platform::services::clipboard::set_text`。Linux 上 `arboard` 的 `Clipboard` 一旦 drop 就失去 selection owner，剪贴板管理器可能来不及读取，因此 `store::write_clipboard()` 在后台线程用 `SetExtLinux::wait_until` 保活约 1.2 秒，再通过 `post_to_main` 回投结果。

属性对话框的「完整路径」用框架的 `SelectableText`（只读字段：拖选/双击/Ctrl+C 复制，键盘输入被挡掉），不要退回普通 `Text`。

### 4.6.1 预览 Provider 与进程内插件

`fs/preview.rs` 定义 `PreviewProvider`：`name/priority/load(path, cancel)`，只产出 `PreviewData`（文本、图片路径、压缩包树、错误），不接触 compose 控件。内置文本/图片/压缩包/依赖都是 Provider；`应用数据目录/preview_plugins/` 下当前平台的原生动态库（`.so`/`.dylib`/`.dll`）也是 Provider，按 `priority` 竞争。插件走 `libloading` 在**进程内**加载，C ABI 导出 `filemgr_preview_abi_version/filemgr_preview_probe/filemgr_preview_load`；输出缓冲区由宿主分配（上限 8 MiB），插件直接 `std::fs` 读目标文件生成 `PreviewData` JSON，不再有沙箱与宿主导入函数。插件与宿主同权限，只能安装可信插件，且必须 `catch_unwind` 防止 panic 跨 ABI 边界。`start()` 用 `fs::spawn_bg_cancellable`（Rayon 池 + 主线程回投，底层 `CancelToken` 仍是 compose 的）在后台优先选 Provider，`Msg::Ready` 由 `mvi::pump()` 回投到 `state::apply_preview_data()`，UI 线程不执行插件代码。**切文件必须取消旧任务**：`ACTIVE` 注册表存 `(generation, CancelToken)`，`start()` 先 `cancel()` 上一个再递增代数；worker 在选 Provider 前后检查令牌，`done` 回投前用 `is_current(generation)` 丢弃迟到结果（插件 C 调用中途不可中断，靠代数兜底）。`state::sync_preview()` 在焦点离开可预览文件时也调 `cancel()`。长任务（`archive::build_with_cancel`）在 ZIP/TAR/7z/RAR/AppImage 枚举循环里查令牌及时退出。可编译示例见 `plugins/preview-example/`；规范见 `docs/preview-plugin-abi.md`。

### 4.6.2 图片预览

`compose::material::widgets::Image` 按解码出的原始尺寸等比 contain 居中绘制，不再把像素拉伸到节点矩形；预览面板只给图片一个最大可见区域即可，不要在应用层按固定宽高比算尺寸。列表缩略图同理由控件保证不失真。

文本预览正文用框架的 `SelectableTextMultiline`（只读）：支持拖选、双击全选/选词、Ctrl+C 复制；每行按原样绘制，不折行不省略，短文本也至少占 16 行填满下半区。控件内部必须用 `remember_updated_state(text)` 而非 `remember(|| mutable_state_of(text))` 持有文本——预览生成完成时文本会从「正在生成预览…」变成真实内容，只捕获首次值会让文本/exe 预览永远卡在占位文案。滚动只作用于文本区——面板外层不再 `.VerticalScroll()`，上方图标/文件名/类型/时间保持固定；文本区自己套一个 `.weight(1,true).VerticalScroll()` 容器做纵向滚动，长行由控件内部的 `field_input_state().scroll` 做横向滚动。`ui::input::on_event` 的 `RawEvent::Wheel` 在 `dx != 0` 且该只读文本聚焦时调 `scroll_selectable_text_horizontal()` 并消费事件（内核只处理纵向 dy）；横向滚动上界由绘制回调用真实等宽样式算出并回写。不要固定画 9 行再补「…」。`ui::preview::text_block()` 现在只画「正在解析压缩包…」这类简短状态文本。

框架实现要点：原始尺寸存在 `image_cache` 的**全局线程安全表**（`submit_decoded` 写入、`dimensions()` 任意线程可读），不是 thread_local——否则组合/绘制线程读不到。解码完成没有状态读取者，内核 `frame()` 在 `consume_decoded()` 返回真时必须 `schedule_all_scopes()` 强制重组，否则 Image 的 token/比例停在占位帧、保留缓存一直复用旧矩形。端到端回归见 `compose-material/tests/image_aspect.rs`。

预览面板与 Space 快速查看的文件图标必须走 `ui::preview::preview_icon()`：先调用 `list::shell_icon_for()` 复用跨平台真实图标（`.exe`、`.desktop`、`.app`、链接），取不到才回退 `icons::draw()`。`PreviewMeta` 带 `is_link`，避免组合期重复做链接判定。

可执行文件预览显示动态依赖：内置 `DependencyProvider` 优先于文本 Provider，`fs::deps` 纯 Rust 解析 ELF 的 `DT_NEEDED` / `DT_RPATH` / `DT_RUNPATH` 与 PE 导入表 DLL（`object` + `pelite`），不调用 `ldd` / `objdump` / `dumpbin`，也不加载目标文件。结果复用 `PreviewData::Text`，因此继续支持多行滚动。

真实图标（列表详情/网格、预览）不能把 `b.image()` 直接拉伸到方形节点：统一用 `ui::icons::draw_image_contain()` 按 `image_cache::dimensions()` 算 contain 矩形，非正方形图标也保持原比例；尺寸未就绪时先不画，等 token 翻转后的重组补上。

### 4.6.3 压缩包预览

`fs/archive.rs` 在后台枚举 ZIP 系（`.zip/.apk/.jar/.aar/.war/.ear`）、TAR 系（`.tar/.tar.gz/.tgz`）、`.7z`（`sevenz-rust`）、`.deb` 和 `.AppImage` 的条目：AppImage 用 `appimage::AppImage::open()` 取 ELF runtime 后的 SquashFS 偏移，再用 `backhand` 纯 Rust `CompressionAction`（xz 走 `lzma-rs`、zstd 走 `ruzstd`）枚举节点，不能启用 backhand 的 `xz`/`zstd` C 链接特性；
`.deb` 是 ar 归档：`find_ar_member()` 自己解析 60 字节头定位 `data.tar.*` 成员（不引 ar 依赖），按后缀选解码器（gz 走 `flate2`、xz 走 `lzma-rs`、zst 走 `ruzstd`、bz2 走 `bzip2`、无后缀裸 tar），再统一交给 `read_tar_from()` 复用 TAR 条目循环（`deb_data_tar()` 是目录预览与包内图标提取的公共入口）；`entry.rs` 把 `deb` 映射为独立的 `Glyph::Deb`，但 `is_archive_preview()` 必须同时包含它，且 `archive::supported()` 仍要接管 `.deb`，否则预览面板卡在「正在解析压缩包…」。
`.rar` 走系统 `7z l -slt`，找不到 `7z/7za/7zz` 时回投词典 key 提示。条目按路径插入目录树并后序汇总各级大小；结果作为 `PreviewData::Archive` 由内置 `ArchiveProvider` 返回，经 `fs::preview` 的 `INBOX` → `mvi::pump()` → `state::apply_preview_data()` 进入视图侧缓存，按路径丢弃过期结果。后台线程不得触碰 `i18n::t()` 或 `MainCell`，错误只回传词典 key，译文在主线程绘制时再取。预览面板用与侧栏导航树一致的箭头/图标/缩进行，并放在独立 `.VerticalScroll()` 容器里（`ui::preview::archive_tree_node()` 用 `.weight(1.0, true)` 占满分隔线以下的剩余高度，内容少时也撑满不留白、内容多时自身滚动；组合最多 200 行）；超过 20000 项只解析前 20000 项并提示截断，渲染到 200 行时再提示一次；ZIP 条目名用 `decode_zip_name()` 从 `ZipFile::name_raw()` 自己解码：**先 UTF-8，失败再 GBK**（中文 Windows 压缩工具普遍不设 UTF-8 标志位，zip crate 的 `name()`/`enclosed_name()` 会按 CP437 解出乱码）。解码后再走 `archive_parts()` 做安全路径拆分（只取 Normal 段，过滤绝对路径/`.`/`..`）。文件达到 512 MB（十进制，与 `human_size` 的四舍五入显示一致，`>=`）的压缩包在 `build()` 入口直接回带词典 key 的提示，不枚举条目，避免巨型包长时间占后台线程；包内图标提取走独立的 100 MB 上限（`is_oversized_icon`），大包直接回退默认矢量图标，不要跟着放宽——否则大 deb 又会把整份 tar 解包进内存，既卡顿又留下永远不翻转的空白占位；`supported()` 的扩展名必须覆盖 `glyph_of` 判为 `Glyph::Archive` 的全部后缀，否则预览面板一直等不到回执、卡在「正在解析压缩包…」；目录行点击展开/折叠，展开状态按压缩包路径隔离。

### 4.6.4 从压缩包复制到目录

预览面板的压缩包目录树支持多选并复制出来，粘贴到任意目录：

- **多选语义**（`ui/preview.rs` 的 `archive_row`，与资源管理器一致）：普通点击=单选，目录顺带展开/折叠；Ctrl+点击=加选/减选；Shift+点击=从上一次点击处连选。修饰键用 `ui::input::mods()` 读引擎实时状态（点击回调本身不带 modifier）。选中集合与连选锚点存在 `state.rs`（`ARCHIVE_SELECTED` / `ARCHIVE_ANCHOR`，按「压缩包路径 + 条目相对路径 + 是否目录」存），与压缩包展开态同属视图侧缓存，不进 `Model`；焦点离开压缩包时 `clear_archive_selection(None)` 清空。
- **复制链路**：选中后树上方出现「复制 (N)」「复制到… (N)」两个按钮，行上右键也有「复制 / 复制到…」。两条路都走 `Intent::CopyArchiveSelection` / `Intent::CopyArchiveSelectionTo` → reducer 发 `Effect::StageArchiveItems` → `store` 清空暂存目录后用 `fs::spawn_bg_cancellable` 在 Rayon 池调 `fs::archive::extract_to()` 解包 → 回执 `Intent::ArchiveStaged`：
  - **「复制」**：暂存路径写进 `m.clip`（`ClipKind::Copy`，压缩包只读所以**不能剪切**）→ 之后 `Intent::Paste` 走完全普通的复制链路（冲突检查、进度框、撤销栈都不用另开一套）。
  - **「复制到…」**：一步到位。reducer 先发 `Effect::PickDirectory`（compose 的 `NativeDialog::pick_folder_async`，后台线程弹原生目录框，结果经 `post_to_main` 回投 `Intent::DirectoryPicked`）→ 选定目录后解包 → `ArchiveStaged` 里发现待办带了目标目录，就直接发 `Effect::CheckConflicts` 走普通复制的传输链路。目标目录等跨回执的上下文存在 `Model::pending_archive_copy`；用户取消目录框就清掉待办、什么都不做。
- **预览面板拿不到键盘焦点**：全工程没用 `focusable`，键盘一律走 `ui::input.rs` 的全局 raw_input 路由，所以预览树里按 Ctrl+C 恒被左侧列表的「复制」接管——预览树的复制只能靠按钮或右键菜单，不要指望快捷键。右键菜单项用 `menu::MItem::new(label, menu::Act::…)` + `menu::open_at_cursor(...)`，动作在 `menu::fire()` 里统一 dispatch。
- **暂存目录**：`fs::ops::staging_dir()` = 应用数据目录下的 `Staging/`，每次暂存前整体清空，所以同一时刻只有一批暂存内容；粘贴后残留留到下次暂存。撤销不受影响（`Copies` 撤销只删目标副本，不动这里的源）。
- **`fs::archive::extract_to(archive, entries, dest, cancel)`**：`entries` 是「压缩包内规范化路径 + 是否目录」，目录连同子树一起解出；解出保留包内相对路径，因此复制源的文件名就是条目自身的名字，粘贴到目标目录后名字与在压缩包里看到的一致。命中判定是「与选中项完全相等，或位于选中目录之下」。支持 ZIP 系（`.zip/.apk/.jar/.aar/.war/.ear`）、TAR 系（`.tar/.tar.gz/.tgz`）、`.deb`（复用 `deb_data_tar()`）纯 Rust 解出；`.7z` / `.rar` 走系统 `7z x`（先用 `7z l -slt` 拿原始成员名，因为树里的 key 是规范化路径，可能与原名差 `./` 前缀）；其余返回词典 key「暂不支持从该压缩包复制文件」。解出路径只拼普通段，绝对路径与 `..` 都被丢掉。zip 常缺显式目录条目，选中目录时按 `is_dir` 补建。
- **不支持 AppImage 提取**：`backhand` 没有公开的单文件读取 API，`sevenz-rust` 只有整体解压，所以 `.appimage` 暂不走复制链路。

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

### 4.8.1 首帧启动耗时（Windows）

Windows 上窗口创建后到首帧 present 之间的同步工作会表现为白屏，按以下约定压低：

- GPU：`compose-core/src/render/gpu.rs` 在 Windows 只枚举 `DX12|VULKAN` 后端，并请求 `LowPower` 适配器——`Backends::all()` 连 GL/DX11 一起初始化、双显卡强制独显是数秒白屏的主因。其它平台维持全后端。
- 字体：应用在 `App::content()` 首句调 `fonts::install_text_context()`，宿主 `resumed()` 在 `create_slot()` 之后才检查 `has_text_context()`，已装配就不再扫描系统字体目录/解析大 TTC。不要恢复成无条件 `init_text_context(default_font_collection())`，那会让 Windows 上 `msyh.ttc`/`simsun.ttc` 被解析两遍。
- 卷枚举：`places::volumes()` 带 30 秒 TTL 缓存，锁只在取/写缓存的短语句内存活；Windows 分支只对 `Fixed`/`RamDisk` 调 `GetVolumeInformationW`/`GetDiskFreeSpaceExW`，网络盘、光驱、可移动盘只显示类型与盘符、容量留 0，避免掉线网络盘和空读卡器的超时拖住首帧。诊断首帧耗时用 `COMPOSE_TRACE_FRAMES=1`。

### 4.8.2 Windows 快捷方式

- `entry::is_link_path()` 是链接判定的唯一来源：Unix symlink 和 Windows `.lnk` 都算。`entry_from()` 必须用它设置 `is_link`，别只看 `DirEntry` 的 symlink 位——Windows 的 `.lnk` 是普通文件，旧写法会让角标完全不出现。
- 快捷方式显示**目标图标**：Windows 用 `fs::entry::parse_lnk_target()` 读 LNK 的 LinkInfo（LocalBasePath + CommonPathSuffix，必要时退回 StringData 的 RELATIVE_PATH），Unix 用 `read_link()`；解析出的目标再走 `glyph_of(ext, is_dir)`。不初始化 COM，后台扫描线程可安全调用。
- 角标用 `icons::draw_link_badge()`：所有快捷方式和符号链接**统一在左下角画白底方块 + 蓝色实心折箭头**（用户提供的角标图，形状见 `LINK_BADGE_*`）；Windows `.lnk` 和 Unix symlink 不再区分，不要退回右下角圆形主题色徽标。详情行、网格格子、侧栏树行都通过它绘制。
- 文件图标提取是**跨平台**的，统一入口是 `fs::shell_icon::{icon_for_path, icon_for_shortcut}`；公共层负责 `IconCache` 缓存、`link_target()` 链接解析、`submit_rgba()` 与 token 翻转，各平台只实现 `platform_rgba()`。列表详情行/网格格子/预览组合期拿 `(image_id, token)`，draw 回调优先 `icons::draw_image_contain()`，失败回退 `icons::draw()` 矢量图标。`image_cache::has()` 就绪后必须翻转 token，否则保留模式缓存不重画首次纹理。`wants_shell_icon()` 决定哪些条目尝试真实图标：链接、`Glyph::Exec`、`.AppImage`、`.deb`、Unix 的 `.desktop` 与 `.app`。
- 图标缓存分两级：进程内 `PATH_CACHE`/`LINK_CACHE` 存 `image_id`；**系统临时目录** `std::env::temp_dir()/filemgr-icon-cache/` 下的磁盘缓存存解码后的 RGBA8，跨进程复用（实测命中 ~100µs，重新 mmap+解析+解 PNG ~17ms）。格式 `magic(8)+mtime_secs(u64)+mtime_nanos(u32)+len(u64)+w(u32)+h(u32)+RGBA`，键为路径哈希；指纹不符或文件损坏一律当未命中。写缓存先写临时文件再 `rename`（Windows 先删旧目标），失败静默降级。只在解析成功时回写，失败不入盘（Unix 内存缓存空结果、Windows 留待重试的语义不变）。缓存逻辑做成 `*_in(dir, …)` 便于测试，测试用独立临时目录。
- `.msi` 用项目自带的 `assets/msi_icon.png`（用户提供的 Windows Installer 图标，93×73 RGBA），`shell_icon.rs` 的 `is_msi_path()` 命中后直接返回 `MSI_ICON` 解码结果，不走 PE/Shell/主题查找也不写磁盘缓存，保证各平台显示一致。`entry.rs` 仍把 `msi` 归到 `Glyph::Exec` 让 `wants_shell_icon()` 尝试真实图标。
- **首次提取走后台线程，组合期绝不阻塞**：`PATH_CACHE.cached_async()` 未命中时只登记占位 `Icon{id, token:0}` 立即返回，`in_flight` 去重用同一占位 id；`fs::spawn_bg`（Rayon 池）里读磁盘缓存/mmap 解析/解 PNG，`done` 回主线程 `submit_decoded`。框架 `Kernel::frame` 每帧 `consume_decoded()` → `schedule_all_scopes()` 触发重组，`ready()` 见 `has(id)` 把 token 翻成 1 → DrawCmd 指纹变化重绘真实图标。绝不能在 `icon_for_path()` 里同步 mmap/解析大 exe，否则打开含大量 exe 的目录会卡顿。链接的目标解析很轻，`icon_for_shortcut()` 仍可同步走 `cached()`。异步链路靠 `drain_main_tasks()` + `consume_decoded()` 在单测里驱动，无需真实内核。
- **后台任务统一走 Rayon 共享池**：`fs/mod.rs` 的 `spawn_bg(f, done)` / `spawn_bg_cancellable(f, done) -> CancelToken` 把 CPU/IO 密集任务丢进 `rayon::spawn` 全局工作窃取池，`done` 经 `post_to_main` 回 GUI 线程。本工程没开 tokio/async-std feature，compose 的 `spawn_blocking` 会退化成每任务一个 `std::thread::spawn`（几十个 exe 就是几十个线程），所以预览与图标提取一律用 Rayon（本机实测 12 核全用上）。worker 里绝不碰 `MainCell`；取消仍用 compose 的 `CancelToken`（只是 `Arc<AtomicBool>`）。需要暂停/继续的传输任务例外，仍走 `spawn_blocking_cancellable`。
- Windows PE（`.exe` / `.dll` / `.mun`）**三平台统一用 `fs::pe_icon::rgba()` 的纯 pelite 实现**，不依赖 `icoextract_rs`、不调 Windows API/Shell：用 `pelite::FileMap` **mmap** 文件（绝不 `fs::read` 整个文件，否则几百 MB 的安装包会让打开目录卡死），分别按 `pe64::PeFile` / `pe32::PeFile` 解析（位数是文件固有的，pelite 无自动判别入口，不能写死 pe64）。自己宽容解析 group icon：遍历 `Name::GROUP_ICON` 目录，取语言子目录第一份 data 的原始字节，按头的 count 读条目并**允许多余尾部字节**——pelite 的 `GroupIcon::new()` 要求长度精确等于 `6+count*14`，会漏掉极点五笔这类 exe，所以不能直接用 `resources.icons()`。图像在 `RT_ICON/<id>` 下，收集所有帧按面积降序逐个拼单帧 ICO、`image` 解码成 RGBA8，第一张成功的就是结果（兼顾 PNG 压缩帧与 BMP 帧）。Windows 的非 PE 目标（快捷方式目标、`.msi` 等）才用 `SHGetFileInfoW` + `DrawIconEx` 画进 32bpp DIB；不要直接 `GetIconInfo` + `GetDIBits`（拿不到 alpha）。
- `.AppImage` 也**三平台统一读取**：`fs::appimage_icon::rgba()` 复用 `archive::open_appimage_squashfs()`（用 `squashfs_offset` 修正 `appimage-rs` 对含 `SHT_NOBITS` 段 ELF 的偏移误判，如 Rebased.AppImage），用 `backhand` 一次遍历节点树，按优先级智能挑图标：① `.DirIcon` 符号链接链（最多 6 层，相对/绝对目标都支持，如 Rebased 的 `.DirIcon -> rebased.png -> usr/bin/idea.png`）② 根目录 `*.desktop` 的 `[Desktop Entry] Icon=` 名字在包内匹配同名 PNG/SVG/ICO/XPM（优先 PNG、`apps/`、接近 128px）③ 包内任意 PNG/SVG 兜底。位图交 `image` crate，SVG/SVGZ 交 `resvg` 等比光栅化（不超过 256px）。不再走 `appimage-rs` 的解包（Windows 上符号链接解包是空操作，统一走本实现），不调 `unsquashfs`、FUSE 或发行版工具；取不到才回退矢量字形。
- `.deb` 的**默认矢量图标是独立的 `Glyph::Deb`**（红色文档 + 封带），不再复用 ZIP 的 `Glyph::Archive`；`entry::is_archive_preview()` 把两者都归入压缩包预览与「压缩包」分类，预览面板才不会丢掉 deb 的目录树。真实图标由 `fs::deb_icon::rgba()` 在 Rayon 池里提取：复用 `archive::deb_data_tar()` 解出 `data.tar.*`，读 `usr/share/applications/*.desktop` 的 `Icon=`，在 `usr/share/icons/hicolor/<size>/apps/` 与 `usr/share/pixmaps/` 下匹配同名 PNG/ICO（优先 `apps/` 与接近 128px 的目录），解码后走公共缓存与 token 翻转；匹配不到回退平台图标，再不到才回退矢量字形。`shell_icon.rs` 的 `is_deb_path()` 命中后才走这条链路，不要为 deb 扫系统主题目录。
- **真实图标取不到必须回退矢量字形，不能留空白**：`shell_icon::icon_for_path()` 首次组合只登记占位 `Icon{id, token:0}`，位图要等后台解码完成才就绪；提取失败时占位会一直留着（token 永不翻转）。因此绘制一律走 `ui::icons::draw_entry_icon()`：它先看 `image_cache::dimensions(id)`，没有就画 `icons::draw()` 的矢量字形。列表详情行、网格格子、预览面板都只用这个入口，不要直接调 `draw_image_contain()`（它尺寸未就绪时直接返回，什么都不画）。同理 `shell_icon::icon_for_path()` 对超限压缩包直接返回 `None`，让 UI 走矢量字形而不是登记占位。
- Unix：PE 文件同样走 `fs::pe_icon::rgba()`；其余 `.desktop` 解析 `Icon=`、ELF 用 freedesktop 主题里的 `application-x-executable`，macOS `.app` 读 `Contents/Resources/*.icns` 并经 `sips` 转 PNG。链接目标由公共 `link_target()` 统一解析（含相对路径），图标主题搜索失败会缓存空结果，避免每次重组重复扫盘。
- `.lnk` 在列表里**隐藏扩展名**：`entry_from()` 把显示名去掉 `.lnk`/`.LNK` 后缀，`path` 仍是真实路径。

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
- 虚拟项（`virtual_item`，如「此电脑」的卷条目）与失效路径只是**不可拖放**，仍是可点击条目：Press 时不能把它们当空白设 `ANCHOR`，否则 Release 写 `SUPPRESS` 会吞掉真正的点击，双击进不了目录。用 `draggable_entry()` 统一判定。
- 模态/菜单/地址栏编辑时 raw 手势让位；行内改名例外，否则空白单击到不了 raw 层。改名框几何统一由 `grid_rename_box` 提供，命中判定要覆盖输入框下半部。
- 所有对话框（含进度）都用 compose 的 `DialogWithTitle`：桌面端由框架开原生无边框窗口，标题栏拖动和右上角关闭由框架负责；`open` 由模型推导，`on_dismiss` 回投对应 Intent（普通框 `Escape`，进度框 `CancelTransfer`），不要在内容里再画一套标题栏。不要自己用 `Overlay + Clickable + Canvas` 画遮罩。「复选框 + 文案」也必须共用一个可点击区。
- `keep_focus_visible` 只在 `Model::focus_scroll`（键盘导航）为真时滚进视口；鼠标点选的行本来就在眼前，别让自动滚动把它往上拽一页。

### 新增键盘快捷键

- 快捷键统一在 `raw_input` 层用 `RawEvent::Key` 拦截；修饰键读事件自带的 `ctrl/shift/alt/meta`，不要用 `mods()` 的全局缓存——它可能比 `ModifiersChanged` 慢一帧。
- 首字母跳转只接受单字符键。像 `"ControlLeft"` 这样的命名键不能读首字符当成字母，否则单按 Ctrl 会跳到以 C 开头的项（大图标视图里尤其明显）。
- 网格（大/中图标）的行索引是行主序：左右键是相邻格（±1），上下键是整行（±列数），PageUp/Down 的 delta 也要带列数（reducer 再乘 10）。不要让左右跨行、上下只走一格——曾因 `ArrowLeft` 误用 `.min(1)`、`ArrowRight` 用列数、上下固定 ±1 导致导航错乱。列数用 `input::grid_columns()`，详情/列表返回 0（上下 ±1、左右不导航）。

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
