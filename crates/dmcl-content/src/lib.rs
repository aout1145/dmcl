//! 内容管理：本地扫描、在线提供方、已装内容识别与依赖解析。
//!
//! 这个 crate 不读配置文件：游戏目录和内容提供方都由调用方传入。
//! 本地扫描只产出展示信息，依赖关系来自在线版本；不做冲突处理。

pub mod contents;
pub mod local;
pub mod model;
pub mod provider;
pub mod resolve;
pub mod upgrade;

pub use contents::InstalledContent;
pub use local::{LocalContent, LocalEntry};
pub use model::*;
pub use provider::{Providers, SearchPage, SearchQuery, VersionFilter};
pub use resolve::{
    InstalledIndex, ResolvedContent, add_roots_with_dependencies, add_with_dependencies,
    is_compatible, latest_compatible_version,
};
pub use upgrade::{
    CandidateCheck, CheckedUpgrade, UpgradeCandidate, UpgradeCheck, UpgradePlan, UpgradeRoot,
    check_candidate, check_candidate_with_latest, is_same_version, plan_upgrades, version_label,
};
