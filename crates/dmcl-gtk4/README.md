# dmcl-gtk4 前端架构

`crates/dmcl-gtk4` —— Dacite 的 GTK4 + libadwaita 前端，框架用 [relm4]。
面向开发者；整体架构见仓库根 [ARCHITECTURE.md](../../ARCHITECTURE.md)，应用层与配置见
[crates/dmcl/README.md](../dmcl/README.md) 与 [crates/dmcl-config/README.md](../dmcl-config/README.md)。

本文讲整体架构与实现约定；单个目录的职责与文件布局放在各目录的 `README.md` 里。

## 概览

- 与 CLI 一样是 Dacite 的一个前端：把 `Config` 翻译成各业务 crate 的 `*Options`、把
  `TaskGraph` 跑起来、把 `TaskEvent` 渲染成界面。业务 crate 一行不改。
- 页面（主页、新建实例等）是 relm4 组件，各自拥有状态、消息与 widget；app 层的共享能力
  收在 `Shell` 服务里；根组件只做组装。
- 整个前端共用一份配置（见下文「共享配置」），组件不各存一份 `Config`，也不把配置
  逐层往下传。
- 目录自动刷新由 `dmcl-watch` crate 统一处理：页面用 `WatchSpec` 描述要监听的文件或目录
  和相关事件，文件目标自动转换为父目录的非递归监听；`notify-debouncer-full` 合并事件，
  连续变更静默后页面再收到一次重扫消息。监听事件同时调用 `dmcl-cache` 的校验失效入口，
  让共享文件摘要缓存只丢弃元数据已变化的路径，保留刚记录的新摘要。
- 进程内缓存的启停由首选项「下载」分类里的两个开关控制，应用层把
  `download.enable_http_cache` 与 `download.enable_file_hash_cache` 分别同步到 HTTP 响应缓存
  （仅 GET / HEAD，按响应 `Cache-Control` / `ETag` 等判定）和文件摘要缓存的进程级单例；其他
  缓存由各自模块构造和持有，不受这两个全局开关影响。
- 一个主页绑定一个根目录；标题栏的根目录菜单可以打开多个主页。所有 root 的主页
  从启动起常驻，关闭标签只影响显示，页面状态和运行中的游戏监视不会丢失。
- 配置文件不存在时，启动后弹出首次设置向导：账户、Minecraft 目录、版本隔离；
  「跳过」需确认并写入当前配置，完成或跳过之后都不再出现。

## 编译与运行

- 本 crate 的 cargo feature **`gtk4` 默认关**，整个 crate 由它门控；`dmcl` 的 `gtk4` feature
  （以及聚合全部功能的 `full`）开启时同时启用 `dmcl-gtk4/gtk4`，默认 workspace 构建因此
  不需要 GTK 开发库。
- 需要系统 **GTK ≥ 4.22 / libadwaita ≥ 1.9**。
- 命令：`dacite gui [frontend]`，前端默认 `gtk4`；显式的 `gui` 命令在前端不可用时直接报错。
- GUI 必须占主线程，所以 `dacite` 先同步读一次配置，再决定启动 GUI 还是创建 tokio runtime
  执行命令行；已有 GUI 的唤醒回调通过 `dmcl_gtk4::run` 的注册参数接入应用层的单实例锁。
- 用到新的 Adw 控件时，把 relm4 的 `gnome_4x` feature 抬到对应版本。

## 更新检查与版本号

`src/update.rs` 只查询 GitHub Release，不下载或替换安装文件：稳定版渠道查 `/releases/latest`，
取 tag 去掉 `v` 前缀作为远端版本；nightly 渠道查 `/releases/tags/nightly`，直接读取发布说明
里的 `版本`（nightly 格式 `<version>-nightly+<提交时间>`，缺少版本时返回错误）作为远端版本。
两个渠道都把远端版本与 `dmcl_config::DISPLAY_VERSION` 做预发布语义的版本号比较，所以同版本
nightly 切到稳定版会提示更新到正式版，nightly 之间按提交时间戳判断新旧，仓库版本更高的
nightly 不会提示降级到旧稳定版，同版本正式版也不会提示更新到 nightly。`launcher.update_channel`
选择渠道（缺省跟随当前构建类型：nightly 构建默认 Nightly，稳定版默认稳定版），
`launcher.auto_check_updates` 控制 GUI 启动时是否在后台检查；首次启动向导期间不自动检查。
更新状态由启动器统一持有，启动检查与首选项「启动器」分类共用，页面显示时还没有开始过检查
会自动检查。发现新版本时弹窗提示：底部为「稍后」与「打开发布页面」两个按钮；启动时自动
检查的弹窗内另有「启动时不再提示」复选框，勾选后关闭弹窗（无论点哪个按钮或直接关闭）会把
`launcher.auto_check_updates` 设为 false，手动检查的弹窗不显示该复选框。确认后在浏览器打开
发布页面。首选项「启动器」分类提供手动刷新、渠道与开关设置，检查失败时在状态标题显示
「无法检查更新」。

编译时设置 `DMCL_OS_MANAGED_UPDATES=1`（或 `true`）可启用「由操作系统管理更新」：启动时
不做更新检查，首选项「启动器」分类只显示「更新由操作系统管理」与当前版本，隐藏刷新按钮、
更新渠道与「启动时检查更新」开关；该开关由 `dmcl-config` 的 build script 归一化并导出。

## 设计取向：遵循 GNOME HIG，优先 Adw 控件

- **能用 Adw 就不用 Gtk**；Gtk 只在 Adw 没有对应控件、或语义明显更合适时使用。
- 窗口 / 外壳用 `AdwApplicationWindow` + `AdwToolbarView` + `AdwHeaderBar`；对话框用
  `AdwDialog` / `AdwAlertDialog`；列表类对话框内容放进 `AdwPreferencesPage`，由
  libadwaita 管理页边距；空状态用 `AdwStatusPage`；加载用 `AdwSpinner`；卡片流式
  布局用 `AdwWrapBox`；设置页用 `AdwPreferencesPage` 及其行控件；标签页用
  `AdwTabView` / `AdwTabBar`。
- **边距分层**：页面与对话框的外框边距走统一入口，视图只负责控件内部间距。
  - 页面滚动内容用 `ScrolledWindow` + `AdwClamp` 居中限宽：最大宽度统一 700，
    `tightening_threshold` 400；内容左右与顶部 24，底部按悬浮栏 / 加载提示预留并
    注明原因。不用页面根 margin 调宽度；窗口变窄时由 clamp 自动回落，
    滚动条仍贴窗口边缘。`AdwClampScrollable` 只用于包裹自身实现 `GtkScrollable` 的
    子控件（如 `GtkListView`），不能直接包普通 `GtkBox`：它只转发滚动参数，普通控件
    不会滚动，内容还会溢出到顶栏。
  - 对话框内容区只使用 `dialog_content` / `dialog_scroll_content` /
    `set_dialog_*_margins`；`DIALOG_PADDING` / `DIALOG_CHROME_SPACING` 只在 `lib.rs` 的
    边距 helper 内引用。对话框保持固定 `content_width`；无滚动条的 `AdwPreferencesPage`
    不再加外框 margin，只给底部操作区 / 提示用 `set_dialog_bottom_margins`。
  - `AdwPreferencesPage`、`AdwPreferencesGroup`、`AdwActionRow`、`AdwExpanderRow`、
    `AdwStatusPage` 自身管理内边距，不给它们或直接容器再套页面级 margin。
  - 控件内部间距优先用容器 `spacing` 或 CSS padding；确需局部外扩时 margin 取小值
    `4 / 6 / 8 / 12 / 18 / 24`，不用 margin 充当布局间隔或补偿滚动条、对齐（图标对齐等
    局部微调除外）。
  - toast、底部胶囊操作栏、悬浮按钮等覆盖层偏移统一 24，不并入页面内容外框规则。
- 对话框标题统一用 `AdwDialog` 的 `title` 属性，由 `AdwHeaderBar` 自动显示标题与关闭按钮；
  需要自定义标题栏按钮时只隐藏系统标题按钮并追加按钮，不手写 `AdwWindowTitle` 与关闭按钮。
- **图标**：UI 图标用 Adwaita 主题的 `*-symbolic`，只挑稳定常见的名字；实例图标用内置
  方块 / 加载器素材或实例目录的 `logo.png`，按原比例完整显示，不裁成圆形。点击实例图标
  打开模态对话框，以三个单选项（自动 / 内置 / 自定义）选择来源：自动右侧预览当前自动图标；
  选中内置后在选项卡片内直接展开一行 7 个图标；自定义已有图片时右侧显示预览且可点击
  重新选择，没有图片时切到自定义会弹出文件选择器。选择后立即生效但对话框保持打开，关闭
  对话框即结束（内置图标在网格中点选具体图标后生效）。图标选择记在实例配置
  `instance.icon`，切换图标不会删除已有的 `logo.png`。
- **样式**：优先 Adw 的标准 class；需要自定义 CSS 时用 class + display 级 provider，
  class 带 `dmcl-` 命名空间。各模块自带 CSS，由 `run` 统一挂上。
- **纯文本**：用户输入、文件路径和外部元数据一律按纯文本显示。`AdwActionRow` /
  `AdwExpanderRow` 的 `use-markup` 默认为开，动态 title / subtitle 必须设
  `set_use_markup(false)`；`AdwAlertDialog` 的标题和正文默认也按 Pango 标记解析，动态 heading /
  body 必须设 `heading_use_markup(false)` / `body_use_markup(false)`；`AdwStatusPage` 的
  description 始终按 Pango 标记解析，动态内容要先 `markup_escape_text`。
- 文案写中文，控件 / 字段名用英文；边距按上文的分层约定处理。

## 状态驱动架构

`gtk4` 下的页面、组件、对话框和工厂行统一使用 relm4 的声明式状态驱动写法：核心是 Elm 式
单向数据流——**Model（状态）→ Message（发生了什么）→ Update（改模型 / 发副作用）→
View（从模型声明式渲染）**。

参考实现可在本地 cargo registry 的 `relm4-0.11.0/examples/` 查看：`simple.rs`（最小
四件套）、`components.rs` / `transient_dialog.rs`（父子组件与对话框）、
`state_management.rs`（单向数据流）、`non_blocking_async.rs`（Command / `update_cmd`）、
`to_do.rs` / `factory_async.rs`（Factory）、`entry.rs` / `data_binding.rs`（输入绑定）；
官方 book 见 <https://relm4.org/book/stable/>。

### 四件套职责

- **Model**：保存状态数据和子组件控制器（`Controller`、`FactoryVecDeque`、`PageToast`
  这类服务）。不保存业务用的普通 GTK 控件句柄（`EntryRow`、`Label`、`Button` 等），也不用
  `Rc<RefCell<_>>` 保管页面状态。项目采用 Model 字段 + `#[watch]` / `#[track = "..."]` +
  `#[block_signal]` 的写法，不使用 `relm4::binding` 风格（`gtk::EntryBuffer` 仅适用于
  `gtk::Entry`，`adw::EntryRow` 没有该属性）。
- **Message（`Input`）**：描述已经发生的事件或用户意图，如 `PathChanged(String)`、
  `Submit`、`Closed`。消息携带事件发生时的值（例如输入文本、标签 id），处理时不再读控件；
  不携带 GTK 控件句柄，这样消息保持普通数据，也能被共享状态的订阅端直接发送。
- **Output**：组件对父组件的输出，如 `Save { ... }`、`Closed`，只通过 `sender.output(...)`
  发出；用 `let _ = sender.output(...)` 或处理错误，不对输出 `.unwrap()`。
- **View**：`view!` 声明控件与绑定。初始值直接写 `model.xxx`，需要随模型刷新的属性加
  `#[watch]`；需要按条件赋值时用 `#[track = "布尔表达式"]`。
- **init**：构造初始模型、子组件、列表和 `view_output!()`，返回
  `ComponentParts { model, widgets }`。耗时逻辑和业务异步任务不在 `init` 里直接执行。
- **update**：把消息应用到模型、通过 `sender.output` 通知父组件、启动命令 / 一次性副作用。
  控件属性通过 `view!` 绑定刷新，不在 `update` 里命令式 `set_sensitive` / `set_label` /
  `set_visible` 或重建控件树；`FactoryVecDeque` 的 `guard()` 增删、一次性静态设置、打开系统
  文件选择器等无法用 `view!` 表达的动作除外。
- 互斥状态用 enum 表达，不用多个可互相矛盾的布尔量 / 集合；派生值（按钮可用性、标题、
  提示文案与样式）由 Model 的方法从状态计算，不缓存第二份真值。
- 只有 Model 变化会触发 `#[watch]` / `#[track = "..."]` 的视图刷新；外部状态变化后通过
  消息通知（例如 `ConfigChanged`）让组件重新读取，共享配置的订阅在组件 `init` 里直接建立。

### 组件类型与后台命令

- 只需要同步状态变化、没有后台任务的组件用 `SimpleComponent`；需要后台任务、异步结果
  回传的组件用完整 `Component`（`SimpleComponent` 的 `ComponentOutput` 固定为 `()`）。
- `#[relm4::component]` 生成 `Root` / `Widgets` 等关联类型，不手写；`update` /
  `update_cmd` 的签名带 `root: &Self::Root`。宏在 `update` / `update_cmd` 之后自动刷新视图。
- 后台任务通过组件命令启动并回传到 `CommandOutput`，在 `update_cmd` 中处理：

  ```rust,ignore
  #[derive(Debug)]
  enum JavaDialogCmd {
      ProbeFinished {
          generation: u64,
          result: Result<JavaDetails, String>,
      },
  }

  #[relm4::component(pub(super))]
  impl Component for JavaDialog {
      type Init = JavaDialogInit;
      type Input = JavaDialogMsg;
      type Output = JavaDialogOut;
      type CommandOutput = JavaDialogCmd;

      view! { /* ... */ }

      fn update(
          &mut self,
          message: Self::Input,
          sender: ComponentSender<Self>,
          root: &Self::Root,
      ) {
          // 应用状态转换；需要后台任务时启动命令
      }

      fn update_cmd(
          &mut self,
          message: Self::CommandOutput,
          sender: ComponentSender<Self>,
          root: &Self::Root,
      ) {
          // 处理后台结果，同样只改模型 / 发输出
      }
  }
  ```

- `ComponentSender` 与 `FactorySender` 提供相同的命令方式：
  - `sender.oneshot_command(async move { ... })`：异步任务，返回一个 `CommandOutput`，随组件
    销毁自动取消；
  - `sender.spawn_oneshot_command(|| { ... })`：同步 / 阻塞或 CPU 密集任务，跑在阻塞线程池
    上，返回一个 `CommandOutput`；
  - `sender.command(|tx, shutdown| async move { ... })`：需要多次发结果或自行处理取消时
    使用；`shutdown` 是 `ShutdownReceiver`；
  - `sender.spawn_command(|tx| { ... })`：阻塞任务里需要多次发 `CommandOutput` 时使用。
- `CommandOutput` 满足 `Debug + Send + 'static`；异步命令的 future 满足 `Send + 'static`。
  阻塞任务不放在异步 future 里直接执行；目录扫描、文件 I/O、PNG 编码等不能占住 GTK
  主线程或 tokio worker。
- 命令结果只在 `update_cmd` 处理。过期异步结果通过模型里的 generation / 请求标识判断，
  不匹配当前状态的结果直接忽略，不改模型。
- 工厂行的后台任务同样走 `FactoryComponent` 的 `CommandOutput` + `update_cmd`。
- `AsyncComponent` 只用于确实需要 `async init` 或异步生命周期的组件；在 `update` 里长期
  await 会阻塞组件处理后续消息，并行后台工作一律用 Command。
- 组件关闭后可能到达的外来回调（`gtk::FileDialog` 回调、watcher、后台线程、`connect_map`
  等）用克隆的 `sender.input_sender().send(...)` 或 `.emit(...)` 并忽略发送失败；不用
  `sender.input(...)`，它在组件运行期结束后会 panic。
- 文件选择器等系统对话框作为一次性副作用在执行动作时打开，选择结果经克隆的
  `input_sender().send(...)` 以消息送回并忽略失败，不存进 Model。
  `gtk::FileDialog::open_future` 返回非 `Send` 且依赖 GLib 主上下文的 future，不在 tokio
  命令里 await 它：

  ```rust,ignore
  let input = sender.input_sender().clone();
  dialog.open(parent.as_ref(), None::<&gio::Cancellable>, move |result| {
      let _ = input.send(JavaDialogMsg::PathPicked(/* ... */));
  });
  ```

- 进程级服务（`ConfigStore` 的落盘桥接、`Shell` 的任务运行器）是服务边界，页面和普通组件
  不手写 `relm4::spawn` + `oneshot` + `spawn_local` 回传消息。

### 父子组件与单向数据流

- 子组件通过初始化参数（`Init`）拿到所需的只读数据快照或依赖（`Shell`、`ConfigRef`、缓存
  等），不反向访问父组件的私有状态。
- 父组件把子组件存成 `Controller<Child>`，用 `.forward(sender.input_sender(), |out| ...)`
  把 Output 映射成父组件的 Input：

  ```rust,ignore
  let dialog = JavaDialog::builder()
      .launch(JavaDialogInit { /* ... */ })
      .forward(sender.input_sender(), |msg| JavaPageMsg::DialogOut(msg));
  self.dialog = Some(dialog);
  ```

- `Controller<C>` 是子组件运行期的所有者，保存在父 Model 中；丢弃它通常会停止子组件。
  对话框在 `Closed` 输出后把 `Option<Controller<...>>` 置为 `None`，会结束该子组件。
  `detach_runtime()` 只用于明确要求子组件脱离父组件生命周期的场景。
- 父→子发消息用 `controller.sender().send(...)`（处理或忽略失败）或 `controller.emit(...)`。
  `emit` 内部对发送结果 `unwrap`，组件已结束时调用会 panic；可能面对已结束子组件的场景用
  `sender().send(...)`。
- 子→父只用 `sender.output(...)`，不调用父组件方法或访问父组件状态。
- 单向数据流：View 只把意图往上发（Output），由状态持有者修改模型，再把状态变化以消息 /
  参数往下传；多个组件不各自持有同一份可变业务状态，也不用跨组件共享的 `Rc<Cell<bool>>`
  上报脏状态——由子组件输出 `Dirty(bool)` 消息，父组件持有自己的普通字段。
- 父组件持有子对话框的 `Option<Controller<...>>`，同一时间只允许一个同类模态对话框。
  由用户直接操作打开、重复请求没有意义的对话框（如 Java、离线账户、根目录、重命名、补丁、
  下载详情与内容更改确认），已打开时忽略重复打开请求；由异步结果产生、可能连续到达且不能
  丢失的请求（如主页实例警告、崩溃报告、升级检查），由所属页面用 `VecDeque` 保存数据，
  当前对话框关闭后再依次展示，不叠放多个同类模态对话框。
- 不把对话框的 `Controller` 与启动闭包抽进通用管理器；排队和打开逻辑留在持有对话框的组件里，
  需要复用的只有纯数据结构时可以单独提取并单测。
- 共享配置只通过 `ConfigStore`：组件持有 `ConfigRef`，写走 `update`，各组件在 `init` 里
  用 `ConfigRef::subscribe` 订阅变更并发送自己的重读消息，不把配置复制到各自的 Model，
  也不由父组件逐层转发。
- 只有一条 Output 时也用 `.forward(...)` 接到父组件的 Input；需要等待子组件多次输出再转发
  的场景，按现有 channel / forward 模式处理，不复制状态。

### View 与绑定规则

- 可变的控件属性写在 `view!` 里并加 `#[watch]`；仅在条件成立时赋值用
  `#[track = "布尔表达式"]`：

  ```rust,ignore
  gtk::Label {
      #[watch]
      set_label: &model.summary,
  }

  gtk::Button {
      #[watch]
      set_sensitive: model.can_submit(),
  }

  #[name(enabled_row)]
  adw::SwitchRow {
      #[track = "model.enabled != enabled_row.is_active()"]
      #[block_signal(enabled_handler)]
      set_active: model.enabled,
  }
  ```

- `#[watch]` 不是只在字段变化时触发，而是每次 `update_view` 都重新执行赋值。显式
  `#[track = "表达式"]` 由 relm4 宏生成 `if` 判断，不需要 `tracker` crate；带 `skip_init`
  时写 `#[track(skip_init, 布尔表达式)]` 或 `#[watch(skip_init)]`。裸 `#[track]` 会借助
  `tracker::track` 生成 `changed(...)` 判断，workspace 没有该依赖，不使用裸 `#[track]`
  或引入 `tracker`。
- `view!` 支持条件 `if` / `match model.some_enum`。在 `match` 分支里解构枚举并引用解构出的
  变量时，使用该变量的属性带 `#[watch]`（或 `#[track = "..."]`）：

  ```rust,ignore
  gtk::Label {
      #[watch]
      set_label: msg,
  }
  ```

  可选语法：`#[watch(skip_init)]` / `#[track(skip_init, 表达式)]` 让属性只在后续更新时设置；
  `#[iterate]` 按迭代器批量调用 setter（例如追加 CSS class）。按需使用，不为简单绑定引入
  复杂度。
- `#[name]` / `#[local]` / `#[local_ref]` 只是接线机制，不是共享状态：
  - `#[name(xxx)]` 给 `view!` 中创建的 widget 命名，使其出现在 `view_output!()` 返回的
    `Widgets` 结构体里，供 `init` 做一次性设置；
  - `#[local]` 引用 `init` 里用同名局部变量按值传入的 widget；
  - `#[local_ref]` 引用 `init` 里已有的 widget 引用（例如 `FactoryVecDeque::widget()`）。

  它们不用于把控件当状态跨回调修改。
- `Component` 的 `pre_view` / `post_view` 仅用于 `view!` 无法表达或会产生不良副作用的控件
  同步（如 `GtkTextView` 的增量文本 / Pango 着色、按实际宽度测量后截断、`ListBox` 选中行、
  一次性焦点请求、进度条 `pulse` 定时器）。条件性同步优先用 `#[track = "布尔表达式"]` +
  `#[block_signal(handler)]` 写在 `view!` 里。使用 `pre_view` / `post_view` 时只读取 Model
  的派生值，先与控件现值比较再修改，操作幂等；不手写 `block_signal` / `unblock_signal`
  之类的低级信号管理（除非有明确注释说明是唯一办法）；不做业务判断、不直接发业务消息，
  业务状态变化仍走 Model / Message / `update`。
- 文本输入不回写用户输入：`#[watch] set_text` 每次刷新都会调用 `set_text`；即使用
  `#[track = "模型文本 != 控件文本"]` 比较当前值，消息异步到达时模型也可能暂时落后于
  已输入的新文本，回写旧值会覆盖新输入并把光标移回开头（Windows 上连续按键或输入法合并
  事件时更明显）。用户输入只经消息更新 Model，不把 Model 回写到输入框。
- 文本输入的初始值用不带 `#[watch]` / `#[track]` 的 `set_text` 一次性设置；之后若需要由
  程序改写（如自动命名、选择文件或目录、同步外部配置），用 `PendingText` 记录目标文本：
  `update` 里 `request(...)`，`view!` 只在 `is_pending()` 时回填并读取 `text()`，用
  `#[block_signal(handler)]` 屏蔽回填触发的信号；每次 `update` / `update_cmd` 开头
  `clear()`，保证只在程序改动的那次刷新回填：

  ```rust,ignore
  #[track = "model.pending_path.is_pending()"]
  #[block_signal(path_handler)]
  set_text: model.pending_path.text(),

  connect_changed[sender] => move |row| {
      sender.input(JavaDialogMsg::PathChanged(row.text().to_string()));
  } @path_handler,
  ```

  不使用 `Cell<bool>` 之类的同步标志屏蔽信号，也不为局部改动引入 `relm4::binding` 风格。
  非文本控件（数字框、下拉框、开关和 CheckButton）条件性回填仍用
  `#[track = "模型值 != 控件值"]` + `#[block_signal(handler)]`。

### 纯状态机与 Effects

交互规则较多的对话框 / 面板，把不依赖 GTK 的状态转换抽成独立模块（如 `state.rs` 或同目录
的 `tests.rs`）：

- 不 import `relm4` / `gtk` / `adw`，不保存 widget、不产生异步；只用普通 Rust 类型。
- 持有完整输入快照和状态，例如 `JavaDialogState { mode, path_text, phase, notice, ... }`；
  互斥阶段用 enum（`Idle` / `Probing { generation, path, save_when_done }` /
  `Ready(Detected)`），generation 由状态机维护。
- 对外提供纯方法，例如 `on_path_changed(&mut self, text: String) -> DialogAction`、
  `on_probe_finished(&mut self, generation, result) -> DialogAction`、
  `on_submit(&mut self) -> DialogAction`；返回的动作只描述副作用：

  ```rust,ignore
  enum DialogAction {
      None,
      StartProbe { generation: u64, path: PathBuf },
      Save { original: Option<PathBuf>, java: JavaInstallation, details: Option<JavaDetails> },
      Close,
  }
  ```

- 组件的 `update` / `update_cmd` 只做「构造事件 → 调状态机 → 执行动作」：`StartProbe` 用
  `sender.oneshot_command` 启动探测，`Save` 发 `sender.output`，`Close` 用 `root.close()`；
  按钮可用性、提示文案 / 样式、标题等 UI 状态由状态机派生方法供 `view!` 读取。
- 状态机直接单测，不依赖 `DISPLAY`。状态转移简单的页面保持 Model + 消息 + 命令即可，不
  机械套用状态机结构。

### 工厂列表（Factory）

- 行项用 `FactoryComponent` + `FactoryVecDeque`：每行自己的 Model、`Input`、`Output`；
  行内状态变化走 `update`，对外动作用 `sender.output(...)`。
- 动态列表的增删改通过 `self.rows.guard()`；给某行发消息用
  `self.rows.send(index, RowMsg)`；位置使用 `DynamicIndex`，需要跨列表变化定位的身份用稳定
  key / 名称，不假设索引永不变化。
- `view!` 无法覆盖的控件属性（例如 Pango attributes、视口懒加载）放
  `FactoryComponent::pre_view` / `post_view` 或组件命令；不在 `update` 里直接抓控件修改。
- 行内后台任务用 `CommandOutput` + `update_cmd`。

### 对话框

- 对话框实现为组件，`view!` 根控件为 `adw::Dialog`（或 `gtk::MessageDialog`）；`Init` 传入
  打开时的数据快照 / 依赖。
- 关闭 / 响应信号只发送 Input 消息：

  ```rust,ignore
  adw::Dialog {
      connect_closed[sender] => move |_| {
          sender.input(JavaDialogMsg::Closed);
      },
      // ...
  }
  ```

- 关闭动作：完整 `Component` 优先使用 `update` 参数里的 `root: &Self::Root` 调用
  `root.close()`，不把 widget 存进 Model；需要异步命令的对话框同样用完整 `Component`。
- 显示用 `glib::idle_add_local_once(move || dialog.present(Some(&window)))` 之类的延后
  `present`；父窗口取 `relm4::main_adw_application().active_window()` / 应用主窗口或由
  调用方传入。
- 保存成功后发送 `Output::Save { ... }` 并关闭自身；父组件收到后写配置、更新列表。取消 /
  关闭不产生保存输出。
- 简单的删除确认等无状态提示可以使用一次性 `adw::AlertDialog` 辅助函数。

### 命名与文件组织

- 命名：`XxxMsg`（Input）、`XxxOut`（Output）、`XxxInit`、`XxxCmd`（`CommandOutput`）；
  状态机内部类型用领域名（`Notice`、`Detected`、`DialogPhase`），不全部塞进一个巨型 enum。
- 单文件行数按 `#[cfg(test)]` 之前的生产代码计算（内联测试模块和同目录 `tests.rs` 不计入），
  生产代码原则上 ≤ 600 行（复杂页面最多 700）；单个 `init` / `update` / `update_cmd` /
  handler ≤ 约 80 行。按职责和内聚性拆分，不为行数或模块数量制造空壳模块；本来应该在一起
  的逻辑放在一起。测试模块较长（约 300 行以上）时可移到同目录 `tests.rs`。大页面可拆目录，
  例如：

  ```text
  pages/settings/launcher/java/
      mod.rs      页面模型、消息、列表 / 搜索 / 配置
      row.rs      JavaRow 工厂组件
      state.rs    对话框纯状态机与校验（可单测）
      dialog.rs   JavaDialog 组件、视图绑定、命令与文件选择
      tests.rs    Java 子域的纯逻辑单测
  ```

- 注释解释「为什么」和必须遵守的约定，不复述「是什么」。移动、拆分或重写页面时同步更新
  对应 `README.md` 的文件布局与设计说明。

### 代码约束

- 业务状态不放在 `Rc<RefCell<_>>`、`Rc<dyn Fn()>` 刷新闭包或信号回调局部变量里，也不把
  `EntryRow` / `Label` / `Button` 等控件副本存进 Model 再直接修改。
- `update` / `init` / `connect_*` 回调里不对无关控件 `set_label` / `set_sensitive` /
  `set_visible` / 重建控件树；界面刷新由 Model 字段 + `#[watch]` / `#[track = "..."]` 或
  `FactoryVecDeque` guard 完成。
- 跨组件状态变化通过 Message / Output；子组件不调用父组件方法或读取父组件状态。
- 普通后台任务走完整 `Component` / `FactoryComponent` 的 `CommandOutput` +
  `oneshot_command` / `spawn_oneshot_command` / `command`，不手写
  `relm4::spawn` + `oneshot channel` + `relm4::spawn_local` 回传消息。
- 异步回调、watcher 等可能晚到的回调使用克隆的 `sender.input_sender().send(...)` 并忽略
  失败；对可能结束的子组件使用 `controller.sender().send(...)`，不用 `emit(...)`。
- 不使用 `Cell<bool>` 同步标志作为常规控件同步手段；不对输出 `.unwrap()`。
- 不引入 `tracker`、binding 库等额外依赖；不在 tokio 命令中 await
  `gtk::FileDialog::open_future`。
- 同一职责只保留一套消息、函数与状态框架。

## 共享配置

整个前端只有一份 `Config`，由 `app/config_store.rs` 管理：

- `ConfigStore` 是进程级单例，在 `app::run` 里用启动时读到的配置初始化。
- 组件需要读配置时拿只读的 `ConfigRef`，需要写时走 `ConfigStore::update`；不接收 `Config`
  参数，也不各存副本。`ConfigRef` 指向共享配置，`update` 原地修改，之前拿到的句柄也能读到
  新值。
- 跨页面自动刷新是「`update` → 共享状态的订阅回调发送消息 → 页面 `#[watch]` 重画」：
  `#[watch]` 本身不会监听外部状态，页面必须先订阅并收到一条消息。组件在 `init` 里调用
  `config.subscribe(sender.input_sender(), |_| Msg::ConfigChanged)`，根组件也订阅一份，
  用来补建新 root 的主页并刷新标题栏菜单；页面之间不再由根组件转发。
- `update` 自己负责异步落盘，并强制调用方传一个失败处理函数（在 GLib 主线程上执行）；
  保存内部串行化。`update` 必须在 GTK 主线程调用。
- 后台任务用 `update_async`：同步改内存并通知页面，返回的 future 只负责落盘。
- 订阅回调在写 guard 释放时同步执行，只能发送消息，不能在回调里读配置、写配置或做耗时
  操作；每次写入都会通知一次，不像 `watch` 那样合并连续修改。
- 读 guard 要短命：`SharedState` 内部是 `RwLock`，不可重入，持着 guard 调 `update` 会自锁。
- 启动时加载配置发现的问题先备份原文件为同目录的 `dmcl.json.bak-*`，再把修复后的配置写回
  （无法恢复时写回默认配置）；弹窗说明恢复结果、备份与写回结果。
- `minecraft.roots` 只增不减：新增 root 时补建常驻主页；删除 root 不销毁页面，只从标题栏
  菜单移除；同名 root 改路径不热更新。

## 目录结构

```text
dmcl-gtk4/
├── README.md                    # 本文：整体架构 + 实现约定
├── Cargo.toml
├── src/
│   ├── lib.rs                   # RelmApp 启动 + 全局 CSS + 对外入口
│   ├── update.rs                # 启动器更新检查：查询 GitHub Release、比较版本
│   ├── app/                     # 界面框架：服务 + 组装 + 首次向导 + 任务对话框
│   │   ├── README.md
│   │   ├── mod.rs / entry.rs / tabs.rs / pages.rs / lifecycle.rs
│   │   ├── config_store.rs      # 全局共享配置
│   │   ├── config_warning.rs    # 配置恢复结果弹窗
│   │   ├── page_host.rs         # 一次性 / 常驻页面宿主与 TabTitle
│   │   ├── shell.rs             # 任务与提示服务
│   │   ├── update.rs            # 更新状态仓库与发布页提示
│   │   ├── renderer.rs          # 启动前按配置选择渲染器
│   │   ├── background_tasks.rs  # 启动时的后台静默任务
│   │   ├── setup/               # 首次启动设置向导
│   │   ├── toast.rs             # 提示堆叠与 ToastHost
│   │   ├── header/              # 标题栏、根目录菜单、关于
│   │   └── tasks/               # 完整任务对话框、单任务状态对话框、任务卡片与警告确认
│   ├── pages/                   # 页面
│   │   ├── home/                # 主页 / 实例磁贴 / 启动停止
│   │   │   ├── mod.rs / logic.rs / relogin.rs / message.rs / state.rs / watch.rs
│   │   │   ├── crash_report/    # 崩溃日志对话框与纯逻辑
│   │   │   └── category_section.rs / instance_card.rs / create_instance.rs / ...
│   │   ├── browse/              # 在线内容浏览域
│   │   │   └── content/         # 可复用内容浏览组件：检索 / 详情 / 版本选择
│   │   ├── settings/            # 首选项与实例设置
│   │   │   ├── common/          # 共用 Java 选择行、缓存、展示文案
│   │   │   ├── game/            # 可复用游戏设置表单（纯状态 + 子组件）
│   │   │   ├── instance/        # 单实例设置：实例信息 / 启动选项 / 调整 / 内容管理
│   │   │   └── launcher/        # 首选项各分类：目录 / 账户 / Java / 外观 / 下载 / 启动器
│   │   └── download/            # 新建实例页、内容下载页与公共组件
│   │       ├── common/          # InstanceSummary / VersionSelect / LoaderSelector / PostInstall
│   │       ├── custom/          # 「自定义」新建实例页
│   │       ├── modpack/         # 整合包导入对话框与在线整合包浏览页
│   │       └── content/         # 通用内容下载页：浏览组件 + 安装流程
│   └── widgets/                 # 跨页面复用的部件与逻辑
│       ├── account_avatar.rs    # 账户头像：默认皮肤、微软皮肤拉取与共享有界缓存
│       ├── account_login.rs     # 微软设备代码登录窗口与流程（账户页 / 启动重试共用）
│       ├── category_picker.rs   # 分类选择器（新建实例 / 实例设置）
│       ├── content_change/      # 内容更改对话框：差异行、依赖开关与版本改选（下载页 / 实例内容页共用）
│       ├── content_list/        # 内容列表：列表组件与视口懒加载 / 行与徽章组件
│       ├── icon_picker.rs       # 更换实例图标模态对话框：自动 / 内置图标 / 自定义
│       ├── instance_icon.rs     # 实例图标来源、自动规则、选择类型与 PNG 编码
│       ├── online_icon.rs       # 在线图标：共享有界缓存与加载解码
│       └── remote_icon.rs       # 在线内容图标组件：异步加载与占位显示
└── assets/                      # 内置素材
    ├── icons/                   # 实例图标内置素材
    └── avatars/                 # 离线账户默认皮肤头像素材
```

## 组件索引

| 范围 | 主要组件 / 服务 | 文档 |
| --- | --- | --- |
| app 外壳 | 根组件、`Shell`、`PageHost` / `PageSlot`、标题栏、toast | [app/README.md](src/app/README.md) |
| 首次启动向导 | `SetupWizard`、完成条件、跳过与保存 | [app/setup/README.md](src/app/setup/README.md) |
| 任务对话框 | `TaskCenter`、`SingleTaskDialog`、`TaskCard` / `TaskContent`、警告确认 | [app/tasks/README.md](src/app/tasks/README.md) |
| 主页 | `HomePage`、`InstanceCard`、启动 / 停止、崩溃报告 | [pages/home/README.md](src/pages/home/README.md) |
| 设置页 | `PreferencesPage` 及目录 / 账户 / Java / 游戏选项 / 外观 / 下载 / 启动器分类 | [pages/settings/README.md](src/pages/settings/README.md) |
| 游戏设置表单 | `GameOptionsPage`、`FormState`、各分组子组件 | [pages/settings/game/README.md](src/pages/settings/game/README.md) |
| 实例设置页 | `InstancePage` 的「实例」「启动」等分类、调整与实例字段级覆盖 | [pages/settings/instance/README.md](src/pages/settings/instance/README.md) |
| 首选项公共组件 | `ChoiceRow`、Java 选项列表、探测缓存与展示文案 | [pages/settings/common/README.md](src/pages/settings/common/README.md) |
| 下载域与公共组件 | 数据流、`InstanceSummary`、`VersionSelect`、`LoaderSelector` | [pages/download/README.md](src/pages/download/README.md) |
| 新建实例页 | `CustomPage` 的装配、联动与安装 | [pages/download/custom/README.md](src/pages/download/custom/README.md) |
| 整合包导入与浏览 | 导入模态对话框、在线浏览页与临时归档清理 | [pages/download/modpack/README.md](src/pages/download/modpack/README.md) |
| 内容浏览组件 | `ContentBrowser`：检索、项目详情、版本选择与已安装标记 | [pages/browse/content/README.md](src/pages/browse/content/README.md) |
| 内容下载页 | `ContentDownloadPage`：浏览组件、内容更改确认与下载任务 | [pages/download/content/README.md](src/pages/download/content/README.md) |
| 内容更改对话框 | `ChangeDialog`、差异行与依赖开关、`VersionChooser` | [widgets/content_change/README.md](src/widgets/content_change/README.md) |

## 消息与边界

消息按组件拆分，不集中在一个文件里。页面直接调注入的 `Shell`；任务对话框自己处理确认与
提示。跨组件的边界只有四条：

- **页面 → `Shell`**：传 `TaskGraph`，拿回可 `await` 的结果句柄；任务事件由 `Shell`
  转发给任务中心。`run_in_dialog` 额外请求单任务状态对话框，`run` 只进入完整任务列表。
- **页面 → 子组件**：通过组件输入消息或 `Sync` 推送只读快照 / 状态；共享状态由父组件持有，
  子组件只发意图 / 动作。
- **子组件 → 页面**：通过组件输出消息上报选择、名称变化、脏状态、安装请求等，父组件用
  `.forward(...)` 接到自己的 Input。
- **页面 ↔ 共享配置**：读取用 `ConfigRef`，写入走 `ConfigStore::update`；组件在 `init`
  里直接订阅共享状态，写完后各自收到消息并重画。

## GTK 测试

分三层：编译 / 静态检查、纯逻辑单测、真实界面验证。前两层进 CI；界面验证在用户自己的
桌面环境完成。

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --features full -- -D warnings
cargo test --workspace --features full --lib
cargo test --workspace
```

GTK 这层的单测不创建 widget，也不依赖 `DISPLAY`；relm4 组件里能抽出来的纯逻辑放在同文件的
`#[cfg(test)]` 模块或同目录的 `tests.rs` 里，重点覆盖行为、边界和容易回归的逻辑。内联测试
模块不计入文件行数上限；体量较大（约 300 行以上）或需要和页面实现分开维护时移入同目录的
`tests.rs`。

控件行为（输入光标、展开、hover、布局、焦点、动画、信号屏蔽等）无法用单测覆盖，以用户在
真实桌面环境看到的 GTK 效果为准。需要自动检查界面时使用 Broadway + Chromium 做临时渲染
验证；它只是浏览器里的软件渲染，不等于真实 GTK 后端。需要联网的测试标 `#[ignore]`，单独
运行。

[relm4]: https://relm4.org
