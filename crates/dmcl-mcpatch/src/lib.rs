//! Dacite 对版本 JSON 的扩展：加载器 patch 与 patch 历史。
//!
//! Mojang 的版本 JSON 只描述游戏本身（[`dmcl_mcmeta::vanilla::VersionJson`]）。Dacite
//! 不改写这份文档来安装加载器，而是在上面叠一层：
//!
//! * 每次安装产出一份 [`VersionJsonPatch`]（`id` 是稳定标识，`name` 是展示名称），
//!   只描述要改的库、主类、启动参数与 tweaker；
//! * 应用过的 patch 连同应用前的原版快照写进 [`VersionJson::patches`]（JSON 键
//!   `dmcl-patches`），`[0]` 永远是原版快照；
//! * 这些约定随 `versions/<name>/<name>.json` 落盘，由 [`VersionJson`] 承载。
//!
//! 读取与合并继承链也放在这里，因为合并时既要处理原版字段，也要保留 patch 历史。
//! 本 crate 不读配置文件，也不知道安装流程；调用方把路径传进来。

mod patch;
mod version_json;

pub use patch::VersionJsonPatch;
pub use version_json::{read_resolved_version_json, read_version_json, VersionJson};
