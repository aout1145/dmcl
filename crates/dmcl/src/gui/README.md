# gui

`crates/dmcl/src/gui` —— 图形前端分派与 GTK4 前端入口。目前只有 GTK4（libadwaita）
一个前端，实现放在 `gtk4` 子模块里，由 cargo feature `gtk4` 门控（默认关，用
`--features gtk4` 开启）。`mod.rs` 负责 `run_default` / `run` 的前端可用性判断与分派；
显式的 `gui` 命令在前端不可用时直接报错，无子命令的默认路径在前端不可用时打印帮助并以
非零状态退出。

## 设计意图

GTK4 + libadwaita 前端在 `src/gui/gtk4`，用 relm4。与 CLI 共用业务 crate：把 `Config`
翻译成 `*Options`、用 `Shell` 跑 `TaskGraph`、把 `TaskEvent` 渲染成页面与任务窗口；业务
crate 不读配置。每个根目录一个常驻主页，关闭标签只影响显示，运行状态、启动链与游戏监视
继续保留。游戏异常退出时由主页的 `crash_report` 显示完整会话日志，并用
`dmcl-crash-analysis` 给出可能原因；对话框还支持导出崩溃日志 zip，不另设顶层诊断模块。
整个前端共用一份 `ConfigStore`。

前端的整体分层、relm4 约定与组件文档见 [gtk4/README.md](gtk4/README.md)。
