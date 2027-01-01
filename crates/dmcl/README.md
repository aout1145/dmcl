# dmcl

产品名 **Dacite**。应用入口 crate：负责进程级单实例锁、前端分派与 `dacite` 二进制。

配置由 `dmcl-config` 负责，命令行与图形界面分别是 `dmcl-cli` 与 `dmcl-gtk4`；workspace 内
本 crate 只依赖 `dmcl-config`、`dmcl-cli` 与 `dmcl-task`，开启 cargo feature `gtk4` 时再
依赖 `dmcl-gtk4`。`full` feature 聚合全部可选功能（目前即 `gtk4`），开发与完整验证统一用
`--features full`；新增可选功能时同步加入 `full`。
`dmcl-gtk4` 未开启 `gtk4` feature 时不编译任何 GTK 代码，默认构建不需要 GTK 开发库。

它是库（`dmcl`）与可执行文件（`dacite`）。`dacite` 先解析参数、取得单实例锁、同步读一次
配置，再分发到 GUI 或命令行。

## 模块布局

```text
lib.rs         库入口
main.rs        可执行文件入口：先取得单实例锁与同步读配置，再决定走 GUI 还是 tokio + CLI
build.rs       把图标与版本信息编译进 Windows 可执行文件
lock.rs        进程级单实例：配置目录文件锁与 GUI 唤醒端点
gui.rs         图形前端分派：前端可用性、错误提示与 `dmcl-gtk4` 启动
```

## 单实例

同一配置目录同时只允许一个 `dacite` 进程：锁是配置目录下 `dmcl.lock` 的操作系统文件锁，
在读配置之前取得，进程退出时由系统释放。第二次启动时，GUI 通过本地 IPC 唤醒已有 GUI 的
窗口（请求早于 GUI 注册回调时先暂存，注册后补发）然后退出；占用锁的进程不是 GUI（没有
监听唤醒端点，通常是 CLI）时，GUI 构建弹窗提示后退出，CLI 直接报错退出。`--help` /
`--version` 由参数解析直接返回，不受限制。GUI 注册唤醒回调通过 `dmcl-gtk4::run` 的注册
参数接入，不反向依赖本 crate。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
- 使用方式、命令与配置键：[README.md](../../README.md)
- 配置层：[crates/dmcl-config/README.md](../dmcl-config/README.md)
- 命令行：[crates/dmcl-cli/README.md](../dmcl-cli/README.md)
- GTK4 前端：[crates/dmcl-gtk4/README.md](../dmcl-gtk4/README.md)
- 业务 crate 的职责与设计：各 `crates/*/README.md`
