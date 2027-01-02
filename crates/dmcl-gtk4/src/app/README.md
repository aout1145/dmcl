# app 层架构（外壳与服务）

`crates/dmcl-gtk4/src/app` —— GTK4 前端的界面框架：根组件、通用服务、页面宿主、
标题栏与任务对话框。整体架构与实现约定见 [gtk4/README.md](../../README.md)。

## 模块职责

```text
mod.rs            根组件：模型、消息与视图，只做组装
entry.rs          应用入口：GTK 初始化、主题 / CSS 挂载与菜单 action 注册
tabs.rs           标签页与常驻主页的打开、切换和清理
pages.rs          一次性页面路由：实例页、内容下载页与在线整合包浏览页的打开及状态同步
lifecycle.rs      启动、关闭确认与退出流程
background_tasks.rs      启动后运行的后台任务（目前是静默升级内置补丁）
update.rs         更新状态仓库、发现新版本弹窗（自动检查带不再提示复选框）与打开链接
config_store.rs   整个前端唯一的共享配置
config_warning.rs 配置恢复结果弹窗
page_host.rs      一次性 / 常驻页面的宿主
renderer.rs       按配置在 GTK 初始化前选定渲染器
window_animation.rs  Windows 下保留 CSD 窗口的系统过渡动画（仅 Windows 编译）
shell.rs          通用任务与提示服务
toast.rs          应用级与页面级提示（ToastHost 组件 + ToastService）
header/           标题栏、根目录菜单、关于
setup/            首次启动设置向导
tasks/            完整任务对话框、单任务状态对话框与任务卡片
```

## 根组件

`app/mod.rs` 只做组装：视图用 `view!` 声明，启动标题栏、提示层与任务对话框，按配置里的全部
`minecraft.roots` 创建常驻 `HomePage`，启动时只给默认 root 建标签页；配置文件不存在时
再启动首次设置向导。后台工作（自动更新检查、内置补丁扫描、窗口状态落盘）通过完整的
`Component` 命令与 `CommandOutput` 回到根组件，不在 `init` 里启动异步任务。
入口、标签维护、页面路由与退出流程分别放在 `entry.rs`、`tabs.rs`、`pages.rs`、
`lifecycle.rs`。

根组件负责应用级动作：打开主页 / 首选项 / 关于、打开新建实例页、配置变更后补建新增 root
的主页、处理标签关闭、退出前把关闭请求交给任务对话框。页面与任务的动作彼此独立，根组件
不缓存页面状态。标签标题、图标与关闭请求都由页面持有的 `TabTitle` 以消息发给根组件，元数据
保存在根组件模型里，并由页面通过 `InstanceOut` 输出上报；关闭标签前
先查模型里的脏标记，需要确认时弹框并把结果以消息送回，再调用
`AdwTabView::close_page_finish`。实例设置标签有未应用的补丁 / 加载器改动时先确认，删除实例等
程序主动关标签时直接关闭。启动时在后台扫描所有 root 的已安装实例，静默升级版本落后、补齐
依赖元数据或移除不再适用的内置补丁，不弹任务对话框也不提示失败；后台任务与手动实例操作共用
`dmcl_game` 的实例级锁。

## 共享配置

`app/config_store.rs` 管理整个前端唯一的一份 `Config`：

- `ConfigStore` 是进程级单例，GUI 入口把启动时读到的配置放进去。
- 读配置拿到只读的 `ConfigRef`，写配置走 `ConfigStore::update`；组件不接收 `Config`
  参数，也不各存副本。
- 组件按需订阅变更：根组件订阅配置变化来补建新 root 的主页、刷新标题栏菜单；页面各自在
  `init` 里订阅自己关心的共享状态（配置或更新状态），收到消息后重读。
- `update` 原地修改共享配置，释放写锁后通知订阅者；异步落盘由 `update` 自己负责，调用方
  必须提供保存失败的处理函数。后台任务用 `update_async`，返回的 future 只负责落盘；
  整份保存用 `save` 返回的 future，由首次启动向导放进组件命令里 await。
- 配置加载发生恢复时，`config_warning.rs` 弹窗说明出问题的配置路径、处理方式与原因，以及
  备份与写回结果；恢复前把原文件备份为同目录的 `dmcl.json.bak-*`，备份成功后写回
  修复后的配置（无法恢复时写回默认配置），备份失败时不覆盖原文件。
- 读 guard 要短命，持着 guard 调 `update` 会自锁。
- 根目录列表只增不减：新增 root 补建常驻主页，删除 root 不销毁页面、只从标题栏菜单移除；
  同名 root 改路径不热更新。

## `Shell`

`app/shell.rs` 是**通用**的任务 / UI 服务，不认识实例与游戏：

- `run` 在 tokio 上跑任务图，把 `TaskEvent` 转发给任务组件，返回一个可 `await` 的结果句柄；
  任务产出不经 `Shell`，保持通用。
- `run_in_dialog` 与 `run` 相同，但额外为这个任务弹出单任务状态对话框；任务仍进入完整
  任务列表，已有单任务对话框时忽略后来的弹窗请求。
- `open_tasks` 主动弹出完整任务对话框。
- `global_toast` 发应用级提示；`page_toast` 只在目标页面可见时显示，页面不可见时直接丢弃。
  `ToastService` 只持有提示层组件的消息发送端，提示列表由 `ToastHost` 的工厂行渲染与定时退场。
- 任务开始 / 结束的提示属于 app 层，始终走 `global_toast`。任务失败除了展示文本，还保留
  是否属于账户需要重新登录的结构化标记，启动页据此弹出登录窗口并自动重试启动。

## 页面生命周期

`app/page_host.rs` 按页面是否需要长期保活分成两种：

- **一次性页面**（如 `CustomPage`、实例设置、内容下载）：实现 `Page`，由 `PageHost` 启动
  组件、创建标签页并保活控制器；标签关闭即销毁。
- **常驻页面**（主页、首选项）：由 `PageSlot<C>` 直接持有组件控制器和标签句柄。重复打开只
  聚焦已有标签；关闭标签只清空句柄，组件和页面状态继续保留，重新打开时把同一个根 widget
  挂到新标签。主页按 root 名字存放在 `Vec<HomeSlot>` 里。

新增一次性页面：在 `pages/` 下写一个 `impl Page` + `#[relm4::component]` 的组件，再在根组件
里 `open_page`。新增常驻页面：在根组件加一个 `PageSlot<C>` 字段，启动时 `launch` 一次，并在
标签关闭时调用它的 `close`。

## 其他部分

- **首次启动向导**：配置文件不存在时打开一个不能直接关闭的模态对话框，复用首选项的账户页
  与目录页；「跳过」需确认并写配置，「完成」要求默认账户和目录都有效。见
  [setup/README.md](setup/README.md)。
- **标题栏**：整行作为 `AdwHeaderBar` 的 title widget，包含根目录菜单、标签栏、任务 / 主菜单
  与窗口按钮；根目录菜单负责打开 / 聚焦主页。主菜单与快捷键共用 `app.*` action。
- **关闭主窗口**：根组件只转发请求，由任务对话框判断是否有未结束任务；有任务时确认后
  取消全部任务，等它们连同回滚结束后才退出。正在运行的游戏不属于任务对话框，关闭窗口
  不会结束它们。
- **窗口状态**：退出前把 `default-size` 和最大化状态写进 `gtk4` 段，写入完成后才销毁窗口；
  启动时恢复。窗口位置交给窗口管理器，不保存。
- **渲染器（实验性）**：`gtk4.renderer` 在 `RelmApp::new`（也就是 `gtk::init`）之前翻译成
  `GSK_RENDERER`；`dacite gui --renderer` 只覆盖本次运行，不写回配置。Windows 上的
  OpenGL / Vulkan 还会追加 `GDK_DEBUG=dcomp`，因为 GTK 4.24 起 DirectComposition 默认
  关闭，缺了它 GPU 渲染器会静默回落到 Cairo。「自动」不碰环境变量，软件（Cairo）不启用
  DComp，保留不依赖 D3D 的兜底路径。配置改动只能下次启动生效。
- **Windows 系统窗口动画**：GTK4 的 CSD 窗口在 realize 时会清掉 `WS_CAPTION` 等原生样式位，
  DWM 因此跳过最小化、最大化、还原等过渡动画。`window_animation.rs` 在主窗口首次显示前
  子类化 HWND，补回原生框架样式、用 `WM_NCCALCSIZE` 隐藏系统标题栏并在 GDK 改样式时保护
  这些位；GDK 按 CSD 清样式时也会按边框差值移动 / 缩放窗口，子类过程在同一次 `SetWindowPos`
  里恢复原矩形，避免每次布局累积缩小或移动。首次显示前用 DWM cloak 遮住窗口，map 后刷新
  框架再取消 cloak，避免首帧前闪出原生标题栏。全屏的 `WS_POPUP` 放行，最大化时客户区夹到
  显示器工作区。`GTK_CSD=0` 的原生装饰窗口不接管。仅 Windows 生效。

## 任务对话框

`TaskCenter` 管理完整任务对话框与单任务状态对话框，细节见 [tasks/README.md](tasks/README.md)。
app 层只负责在根组件里启动它，并把 `Shell` 产生的事件转给它。
