# dmcl

产品名 **Dacite**。应用层：唯一知道配置文件存在的一层，同时提供命令行（`cli`）与 GTK4
图形界面（`gui`，由 cargo feature `gtk4` 门控）。它把全局配置与实例覆盖读成 `Config` /
`LaunchConfig`，翻译成各业务 crate 的 `*Options`，再分发命令或驱动界面。

它是库（`dmcl`）与可执行文件（`dacite`）。在 workspace 内依赖全部业务 crate；
`relm4` / `sysinfo` / `notify` / `notify-debouncer-full` 只在 `gtk4` feature 下编译，
`keyring` 只在应用层使用。

## 模块布局

```text
lib.rs         库入口
main.rs        可执行文件入口：先取得单实例锁与同步读配置，再决定走 GUI 还是 tokio + CLI
build.rs       生成界面 / CLI 的完整版本号，并把图标与版本信息编译进 Windows 可执行文件
update.rs      启动器更新检查：查询 GitHub Release、比较稳定版 / nightly
app_lock.rs     进程级单实例：配置目录文件锁与 GUI 唤醒端点
config/        整份配置读写、格式版本、分段恢复与各配置段（见 src/config/README.md）
cli/           命令行定义、本地化、进度与各子命令（见 src/cli/README.md）
gui/           图形前端分派与 GTK4 前端（见 src/gui/README.md、src/gui/gtk4/README.md）
```

## 单实例

同一配置目录同时只允许一个 `dacite` 进程：锁是配置目录下 `dacite.lock` 的操作系统文件锁，
在读配置之前取得，进程退出时由系统释放。第二次启动时，GUI 通过本地 IPC 唤醒已有 GUI 的
窗口（请求早于 GUI 注册回调时先暂存，注册后补发）然后退出；占用锁的进程不是 GUI（没有
监听唤醒端点，通常是 CLI）时，GUI 构建弹窗提示后退出，CLI 直接报错退出。`--help` /
`--version` 由参数解析直接返回，不受限制。

## 更新检查与版本号

`update.rs` 只查询 GitHub Release，不下载或替换安装文件：稳定版渠道查 `/releases/latest`，
取 tag 去掉 `v` 前缀作为远端版本；nightly 渠道查 `/releases/tags/nightly`，直接读取发布说明
里的 `版本`（nightly 格式 `<version>-nightly+<提交时间>`，缺少版本时返回错误）作为远端版本。
两个渠道都把远端版本与当前构建的 `DMCL_DISPLAY_VERSION` 做预发布语义的版本号比较，所以
同版本 nightly 切到稳定版会提示更新到正式版，nightly 之间按提交时间戳判断新旧，仓库版本
更高的 nightly 不会提示降级到旧稳定版，同版本正式版也不会提示更新到 nightly。
`launcher.update_channel` 选择渠道（缺省跟随当前构建类型：nightly 构建默认 Nightly，
稳定版默认稳定版），`launcher.auto_check_updates` 控制 GUI 启动时是否在后台检查；首次启动
向导期间不自动检查。更新状态由启动器统一持有，启动检查与首选项「启动器」分类共用，页面
显示时还没有开始过检查会自动检查。发现新版本时弹窗提示：底部为「稍后」与「打开发布页面」
两个按钮；启动时自动检查的弹窗内另有「启动时不再提示」复选框，勾选后关闭弹窗（无论点哪个
按钮或直接关闭）会把 `launcher.auto_check_updates` 设为 false，手动检查的弹窗不显示该复选框。
确认后在浏览器打开发布页面。首选项「启动器」分类提供手动刷新、渠道与开关设置，检查失败时
在状态标题显示「无法检查更新」。

编译时设置 `DMCL_OS_MANAGED_UPDATES=1`（或 `true`）可启用「由操作系统管理更新」：启动时
不做更新检查，首选项「启动器」分类只显示「更新由操作系统管理」与当前版本，隐藏刷新按钮、
更新渠道与「启动时检查更新」开关。`build.rs` 会把该环境变量归一化为 `1` / `0` 注入。

`build.rs` 在编译时生成 `DMCL_DISPLAY_VERSION`，用于界面「关于」、更新页和
`dacite --version`：`DMCL_BUILD_CHANNEL` 缺省为 nightly，只有显式设为 `stable` 才显示
纯 `<version>`；nightly 显示为 `<version>-nightly+<提交时间戳>`，取不到提交时间时显示
`<version>-nightly`。提交时间依次从 `DMCL_COMMIT_TIME`、`SOURCE_DATE_EPOCH` 或 git 仓库
获取；两个渠道都用完整显示版本做版本号比较。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
- 使用方式、命令与配置键：[README.md](../../README.md)
- 配置层：[src/config/README.md](src/config/README.md)
- 命令行：[src/cli/README.md](src/cli/README.md)
- 图形界面：[src/gui/README.md](src/gui/README.md)
- GTK4 前端：[src/gui/gtk4/README.md](src/gui/gtk4/README.md)
- 业务 crate 的职责与设计：各 `crates/*/README.md`
