//! 内容管理：本地扫描、在线提供方、依赖求解、安装计划。
//!
//! 这个 crate 不读配置文件：游戏目录、依赖清单和内容提供方都由调用方传入。
//! 本地扫描只产出展示信息，依赖和冲突一律来自在线版本。

pub mod installed;
pub mod local;
pub mod manager;
pub mod manifest;
pub mod model;
pub mod plan;
pub mod provider;
pub mod resolve;

pub use installed::InstalledContent;
pub use local::{LocalContent, LocalEntry};
pub use manager::ContentManager;
pub use manifest::Manifest;
pub use model::*;
pub use plan::{Plan, PlannedFile};
pub use provider::{Providers, SearchPage, SearchQuery, Sort, VersionFilter};
pub use resolve::Resolution;
