//! 内容管理：本地扫描、在线提供方、已装内容识别与统一内容更改模型。
//!
//! 这个 crate 不读配置文件：游戏目录和内容提供方都由调用方传入。
//! 本地扫描只产出展示信息，依赖关系来自在线版本；不做冲突处理。

mod change;
mod installed;
mod local;
mod model;
mod provider;
mod upgrade;

pub use change::{
    ApplyPlan, Candidate, ChangeAction, ChangeContext, ChangeRoot, ChangeSession, CurrentState,
    DesiredGraph, Installed, InstalledFile, Node, NodeId,
};
pub use installed::InstalledContent;
pub use local::{LocalContent, LocalEntry};
pub use model::*;
pub use provider::{
    ProviderOptions, Providers, SearchPage, SearchQuery, VersionFilter, effective_api_key,
};
pub use upgrade::{
    CandidateCheck, UpgradeCandidate, UpgradeCheck, UpgradeContext, UpgradeRootCandidate,
    check_candidate, collect_upgrades,
};
