//! Dacite 的加载器 patch 与安装历史。
//!
//! Mojang 的版本 JSON 只描述游戏本身（[`dmcl_mcmeta::vanilla::VersionJson`]）。Dacite
//! 不改写这份文档来安装加载器，而是在上面叠一层：
//!
//! * 每次安装产出一份 [`VersionJsonPatch`]（`id` 是稳定标识，`name` 是展示名称），
//!   只描述要改的库、主类、启动参数与 tweaker，以及声明式的 `requires` / `conflicts`
//!   依赖（对 Minecraft、原版 libraries 或其他补丁）；
//! * 应用 patch 后的最终版本文档写进 `versions/<name>/<name>.json`，保持标准 Minecraft
//!   格式；原版快照与已应用的 patch 作为 [`PatchHistory`] 单独写进
//!   `versions/<name>/.dmcl/patches.json`；
//! * 历史文件由 `format` 字段约束，解析严格；文件损坏或不兼容时只影响历史，不阻断启动；
//! * 依赖统一对照原版快照校验，补丁间依赖还会排序并检查冲突。
//!
//! 读取与合并继承链也放在这里，因为合并时既要处理原版字段，也要保留版本文档语义。
//! 本 crate 不读配置文件，也不知道安装流程；调用方把路径传进来。

mod deps;
mod history;
mod patch;
mod version;

pub use deps::{
    check_and_order_patches, check_history_patches, check_patch, parse_release_date,
    requires_patch, DependencyContext, LibraryRequirement, MinecraftRequirement,
    PatchDependencyView, PatchReference, PatchRequirement, PatchVersion, ReleaseRange,
    VersionConstraint, VersionRange,
};
pub use history::{
    patch_history_path, read_patch_history, read_patch_history_sync, PatchHistory, HISTORY_FORMAT,
};
pub use patch::{build_version, PatchedVersion, VersionJsonPatch};
pub use version::{read_resolved_version_json, ResolvedVersionJson};
