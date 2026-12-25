//! 统一的内容更改模型：磁盘当前状态、需求依赖图、差异判定与执行计划。
//!
//! 下载新内容、升级本地内容与补齐依赖共用这一套模型。图节点只保存非空 slug 与
//! [`ProjectVersion`]，展示用的项目摘要留在图外缓存。

mod graph;
mod plan;
mod session;
mod state;

pub use graph::{Candidate, DesiredGraph, Node, NodeId};
pub use plan::ApplyPlan;
pub use session::ChangeSession;
pub use state::{ChangeAction, ChangeContext, ChangeRoot, CurrentState, Installed, InstalledFile};

#[cfg(test)]
mod tests;
