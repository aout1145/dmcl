# dmcl

产品名 **Dacite**。应用层：唯一知道配置文件存在的一层，同时提供命令行（`cli`）与 GTK4 图形界面（`gui`，
由 cargo feature `gtk4` 门控）。它把全局配置与实例覆盖读成 `Config` / `LaunchConfig`，
翻译成各业务 crate 的 `*Options`，再分发命令或驱动界面。

它是库（`dmcl`）与可执行文件（`dacite`）。在 workspace 内依赖全部业务 crate；
`relm4` / `sysinfo` / `notify` / `notify-debouncer-full` 只在 `gtk4` feature 下编译，
`keyring` 只在应用层使用。

## 模块布局

```text
lib.rs         库入口
main.rs        可执行文件入口：先同步读配置，再决定走 GUI 还是 tokio + CLI
build.rs       把图标与版本信息编译进 Windows 可执行文件
config/        mod.rs 整份文档读写、格式版本与分段恢复
               account.rs / java.rs / root.rs / launch.rs / download.rs / gtk4.rs 各配置段
               instance.rs 实例 dmcl.json 的 instance 段（分类）
cli/           mod.rs 命令定义、本地化与分发；progress.rs 终端进度；cancel.rs Ctrl-C 取消
               commands/ install / launch / list / account / root / java
gui/           mod.rs 前端分派；gtk4/ GTK4 + libadwaita 前端（见其 README）
```

## 设计意图

### 唯一的配置读取层

除 `dmcl` 外，没有任何 crate 会去读配置文件。这一层把配置翻译成各业务 crate 的 `*Options`，
业务 crate 因此可以被 GUI / TUI / 测试用自定义选项直接调用。启动配置由
`Config::launch_options` 翻译成启动链 / 游戏参数 / 进程参数三份选项，以及生成参数用的游戏
目录。配置的键、默认值与用户可见含义在 `config/` 各段定义和根 README 里说明。

### 全局配置与实例覆盖

全局配置包含 `format` 与 `launch` / `accounts` / `javas` / `minecraft_roots` /
`minecraft_root` / `download` / `gtk4`。保存时先写临时文件再改名覆盖；配置按字段 / 条目严格
解析：坏字段回退默认值、动态表坏条目丢弃，未知字段与未知段忽略，其余配置保留。读取发现需要
恢复时先把原文件备份成同目录的 `dmcl.json.bak-*`，再把修复后的配置写回；无法恢复的问题（读取
失败、JSON 语法错误、顶层不是对象、`format` 不合法或高于当前版本、缺少 `format`）回退默认
值或当前格式后写回。备份失败时不覆盖原文件；问题、备份与写回结果汇总成 `ConfigError` 由 CLI
打印到 stderr、GUI 弹窗提示。`format` 用于稳定版大版本迁移，nightly 的日常结构变化靠严格
解析失败后备份恢复，不为每次提交写迁移。微软凭据存在系统钥匙串，配置里只写玩家名与 uuid。

实例配置位于 `versions/<version_name>/.dmcl/dmcl.json`，带自己的 `format`（缺失时按当前
版本恢复并产生警告）；`launch` 以全局配置为底逐字段覆盖（坏字段与失效的账户 / Java 选择都
回退全局值，合法覆盖保留），`instance.category` 记录分类。异步读取实例配置（CLI / GUI 启动、
实例设置页初始化）时先取得该实例的 `dmcl_game::InstanceLock`，发现恢复需要先备份原文件，再
写回字段级修复（移除坏字段与未知项、删除未知段、补齐 `format`）；JSON 语法错误、顶层不是
对象、`format` 不兼容或读取失败时写回只含当前 `format` 的默认实例配置。同步展示读取只在
内存中解析恢复，不备份、不写回；设置页打开时的异步读取负责修复。实例配置的各类异步写入与
自动修复都共用同一把实例锁，与同一实例的安装 / 更新 / 启动串行化。写入前校验格式版本，
无法解析、缺少 `format` 或版本不兼容时拒绝覆盖已有原文件（新建文件写入当前 `format`）。

### 根目录与 Java 缓存

应用层取用根目录时才把「名字 → 路径」绝对化，读取与整体保存不会改写路径写法。`minecraft_root`
只决定启动时默认打开哪个根目录，CLI 的 `--root` 只影响本次运行。

`java search` 与首选项里的搜索会扫描本机，按路径去重后把路径 / 大版本 / 架构合并进全局
`javas`；之后启动只读这份缓存。`javas` 里存的是 java / javaw 可执行文件所在的目录，
执行时再拼上 `JAVA_EXECUTABLE`（Windows 上是 `javaw.exe`）。搜索时 GUI 会探测现有条目并
直接删除无法执行或版本不可用的，CLI 需要 `--prune` 才删除，`--dry-run` 只打印将要新增与
移除的条目。CLI 启动只认配置，不会扫描或下载；GUI 没有可用条目或没有匹配版本时会先扫描
本机，仍没有则下载 Mojang JRE 并写回配置。安装器 processor 使用的 Java 与启动 Java 分开，
由 `download.java` 决定。

### CLI

CLI 用 `clap` derive 定义命令，命令定义、本地化与分发在 `cli/mod.rs`，各命令实现按子命令
拆在 `cli/commands/` 下：`install.rs`、`launch.rs`，`list/`（已安装版本与各来源的可用
版本）、`account/`、`root/`、`java/`。界面语言为中文，命令名、参数名、配置键保持英文。
不带子命令时，编译了 `gtk4` 就打开 GUI，否则打印帮助并以非零状态退出；显式的
`dacite gui` 在前端不可用时直接报错。

所有列表统一为 `[* ]主名称  淡色说明`：只有当前 / 默认项带 `*`，其余行从行首开始。
版本列表从旧到新输出，新版本落在终端底部，方便直接看到最新几项。

`install` 与 `launch` 的任务图会把 Ctrl-C 转成取消：第一次取消并执行已登记的回滚（安装会
删掉本次新建的版本目录），再按一次直接退出；取消时退出码为 130。`install --force` 在安装前
删除同名的版本目录，用来重装或清理回滚失败留下的半成品。`launch` 启动游戏进程后不再等待它
退出，游戏继续继承当前终端的 stdout / stderr。

### GUI

GTK4 + libadwaita 前端在 `src/gui/gtk4`，用 relm4，由 cargo feature `gtk4` 门控。与 CLI
共用业务 crate：把 `Config` 翻译成 `*Options`、用 `Shell` 跑 `TaskGraph`、把 `TaskEvent`
渲染成页面与任务窗口；业务 crate 不读配置。每个根目录一个常驻主页，关闭标签只影响显示，
运行状态、启动链与游戏监视继续保留。游戏异常退出时由主页的 `crash_report` 显示完整会话
日志，并用 `dmcl-crash-analysis` 给出可能原因；对话框还支持导出崩溃日志 zip，不另设顶层
诊断模块。整个前端共用一份 `ConfigStore`。

前端的整体分层、relm4 约定与组件文档见
[crates/dmcl/src/gui/gtk4/README.md](src/gui/gtk4/README.md)。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
- 使用方式、命令与配置键：[README.md](../../README.md)
- 业务 crate 的职责与设计：各 `crates/*/README.md`
