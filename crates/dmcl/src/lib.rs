//! Dacite 应用层：单实例锁与前端分派。
//!
//! 配置由 `dmcl-config` 负责，命令行与图形界面分别是 `dmcl-cli` 与 `dmcl-gtk4`；
//! 这里只保留进程级单实例、按构建选择前端，以及生成 `dacite` 二进制的入口。

pub mod gui;
pub mod lock;
