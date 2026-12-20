//! 内容管理：本地扫描、在线提供方、已装内容识别与依赖解析。
//!
//! 这个 crate 不读配置文件：游戏目录和内容提供方都由调用方传入。
//! 本地扫描只产出展示信息，依赖关系来自在线版本；不做冲突处理。

mod cache;
mod contents;
mod local;
mod model;
mod provider;
mod resolve;
mod upgrade;

pub use cache::invalidate_content_paths;
pub use contents::InstalledContent;
pub use local::{LocalContent, LocalEntry};
pub use model::*;
pub use provider::{
    ProviderOptions, Providers, SearchPage, SearchQuery, VersionFilter, effective_api_key,
};
pub use resolve::{ContentContext, ResolvedContent, Resolver};
pub use upgrade::{
    CandidateCheck, CheckedUpgrade, UpgradeCandidate, UpgradeCheck, UpgradePlan, UpgradeRoot,
    check_candidate, plan_upgrades,
};
