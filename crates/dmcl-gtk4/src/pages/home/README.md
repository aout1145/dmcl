# 主页

`crates/dmcl-gtk4/src/pages/home` —— 一个 Minecraft 根目录下的实例列表、运行状态与
游戏进程。整体架构见 [gtk4/README.md](../../../README.md)。

## 职责

- 监听该 root 下 `versions/` 的变化，展示实例磁贴并按分类分组；
- 创建实例（自定义新建实例页、导入本地整合包模态对话框或在线整合包浏览页）；
- 管理实例（打开实例设置页，同一实例只开一个标签）；
- 启动 / 取消 / 停止实例，并跟踪游戏进程状态；
- 读取实例配置并处理启动覆盖与警告。

## 文件布局

```text
mod.rs               主页组件：视图、消息分发与初始化
logic.rs             启动 / 停止、配置读取、列表同步与对话框生命周期
relogin.rs           凭据失效时的重新登录与自动重试启动
state.rs             纯运行状态机（活动实例阶段、停止动作、重试判定）与单测
message.rs           HomeMsg、HomeOut、HomeCmd 与实例条目
watch.rs             版本列表读取、图标识别、目录监听策略与单测
category_section.rs  分类分组工厂组件与分组单测
instance_card.rs     实例磁贴工厂组件
create_instance.rs   创建实例方式选择对话框组件（自定义 / 整合包 / 导入）
instance_warning.rs  实例配置警告确认对话框组件
crash_report/
  mod.rs             崩溃现场、日志读取 / 分类 / zip 导出纯逻辑与单测
  dialog.rs          CrashReportDialog 组件：日志显示、分析卡片与导出命令
java.rs              主页启动时的 Java 选择与自动安装写回
```

## 一个主页 = 一个 root

`HomePage` 初始化时带该 root 的路径。版本目录监听、实例配置读取、安装参数与启动参数都只用
这个 root，不读取全局默认根目录。页面持有全局 `ConfigStore` 的只读句柄，启动 / 安装
时现读配置，运行时改配置立即生效。

主页从程序启动起常驻，标签只是挂载点：关闭标签不会中止目录 watcher、monitor task 或
`GameMonitor`，游戏继续运行；重新打开同一 root 时把同一个根 widget 挂回新标签，选中项、
运行状态和启动链都保留。

## 设计约定

- 状态驱动：视图全部用 `view!` 声明，实例按分类分组，组内用
  `FactoryVecDeque<InstanceCard>` 排磁贴。状态、计数、按钮文案与可用性都由 Model 派生，
  `update` / `update_cmd` 只改模型、发输出或启动命令。
- 运行状态只有一份：`state.rs` 的 `RuntimeTable` 用互斥阶段表示读取配置、启动链、取消中、
  运行与停止中；目录重新加载时从运行状态表恢复，不把 Running 重置成 Idle。启动 / 配置读取
  使用 generation / token 丢弃过期结果。
- 后台任务全部走完整 `Component` 的 `CommandOutput`：列表扫描、实例配置读取、启动链等待、
  进程监视、登录凭据保存、目录监听（`sender.command` + `ShutdownReceiver`）都在
  `HomeCmd` 中回传，`update_cmd` 统一处理；进程停止信号用 `Notify` 控制。
- 列表同步只做必要改动：可见版本集合、分组或图标变化时才通过 `FactoryVecDeque` guard
  重建分组；选中与运行状态变化只向磁贴发 `CardMsg::Sync` 消息刷新自身视图。
- 显示列表 = 目录里已安装的版本 ∪ 正在启动 / 运行 / 停止的版本。活动但目录暂时不存在的
  版本追加为幽灵卡片，保证仍有停止入口；幽灵卡片没有图标，显示首字母头像。
- 磁贴图标按实例 `.dmcl/dmcl.json` 的 `instance.icon` 选择：内置图标直接显示对应素材，
  `"custom"` 或旧实例缺省该字段时用 `versions/<名称>/logo.png`，`null` 或回退时按识别结果
  自动选择（Forge / NeoForge / Fabric 优先于 OptiFine，OptiFine 优先于原版类型；版本 JSON
  读不出来或识别不出版本类型时用红石块）。`logo.png`、实例配置与版本 JSON 的写入都会触发目录
  watcher 刷新。图标按原比例完整显示，不裁成圆形。
- 首次扫描版本目录期间显示载入动画，避免空状态先闪一下；已有列表时的后台刷新保持原内容，
  不切换到载入页。
- 分类只由实例 `.dmcl/dmcl.json` 的 `instance.category` 决定；缺省或空白归入「未分类」，分组顺序
  按分类首次出现的顺序，未分类固定最后。坏文件按未分类处理，不影响整个列表。
- 启动时异步读取实例配置；有警告时实例配置已先备份原文件并写回修复结果（或默认配置），
  再由 `InstanceWarningDialog` 说明警告、备份与写回结果（失败时显示原因），确认后用
  「全局 `launch` + 实例覆盖」和本页 root 拼出启动链，交给 `Shell` 并弹出单任务状态对话框。
  警告框、创建实例框、导入整合包对话框与崩溃日志框都由主页以 `Controller` 持有并
  `forward` 输出；同类对话框同一时间只开一个，多个警告 / 崩溃报告排队依次弹出，重复打开
  请求直接忽略。启动链读取版本
  后若补丁历史无法识别或依赖声明不满足，会通过任务警告弹窗让用户确认继续或中止。启动链不挂
  在标签生命周期上，关闭标签后继续。
  GUI 会给 `ProcessOptions.log_path` 填 `session_log_path`，把本次启动的 stdout / stderr
  写进临时目录下的会话日志。
- 启动 Java 使用主页自己的解析策略：按路径指定时只认配置；自动选择时先读配置缓存，没有可用
  条目才扫描本机，仍没有匹配版本时由启动链下载 Mojang JRE 并写回配置。
- 进程正常退出或用户停止时只弹全局提示；用户停止先请求优雅退出，最多等 10 秒，超时后再
  强制结束。异常退出用 `CrashReportDialog` 读取本次会话的完整日志并按级别着色，日志上方
  显示 `dmcl-crash-analysis` 给出的可能原因（会话日志与它末尾指出的崩溃报告一起分析），
  并允许导出包含 `output.log`、`latest.log`、崩溃报告、启动参数与系统信息的 zip。日志读取
  与导出在阻塞线程池执行；日志文本与 Pango 着色由 `post_view` 把缓冲区内容与模型比较后
  同步（视图属性无法表达）。导出文件选择器用克隆的消息发送者回传路径，完成后用全局提示
  报告路径。
- 游戏退出 / 启动失败等应用级反馈走全局提示，页面内反馈走页面提示（页面不可见时丢弃）。
- 启动链的登录节点发现账户凭据缺失或 refresh token 失效时，直接弹出重新登录窗口；成功后
  覆盖该账户的凭据与配置并自动重试本次启动，取消或登录失败则放弃重试。命令行启动遇到
  同样情况仍报错退出，并提示运行 `dacite account login`。
