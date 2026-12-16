//! Dacite 的安装历史：原版快照与已应用的 patch。
//!
//! 历史单独写在 `versions/<name>/.dmcl/patches.json`，不混进标准 Minecraft 版本文档。
//! 格式由 `format` 字段约束，解析严格；文件损坏或不兼容时只影响历史，不阻断启动。

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use dmcl_mcmeta::layout::version_dir;
use dmcl_mcmeta::vanilla::VersionJson as VanillaJson;
use serde::{Deserialize, Serialize};

use crate::patch::VersionJsonPatch;

/// 补丁历史文件的当前格式版本；大版本迁移时递增。
pub const HISTORY_FORMAT: u64 = 1;

/// 版本目录里的 `.dmcl/patches.json` 路径。
pub fn patch_history_path(root: &Path, version_name: &str) -> PathBuf {
    version_dir(root, version_name)
        .join(".dmcl")
        .join("patches.json")
}

/// 一次安装留下的 patch 历史。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchHistory {
    pub format: u64,
    /// 应用 patch 之前的原版快照。
    pub base: VanillaJson,
    /// 按应用顺序排列的 patch。
    pub applied: Vec<VersionJsonPatch>,
}

impl PatchHistory {
    pub fn new(base: VanillaJson, applied: Vec<VersionJsonPatch>) -> Self {
        Self {
            format: HISTORY_FORMAT,
            base,
            applied,
        }
    }

    /// 原版快照里的 Minecraft 版本号。
    pub fn mc_version(&self) -> Option<&str> {
        self.base.id.as_deref().filter(|id| !id.is_empty())
    }
}

/// 先只读 `format`，避免未来格式新增字段时被严格解析提前报成语法错误。
#[derive(Deserialize)]
struct HistoryFormat {
    format: u64,
}

/// 解析并检查格式版本后的 patch 历史。
fn parse_history(text: &str, path: &Path) -> Result<PatchHistory> {
    let header: HistoryFormat = serde_json::from_str(text)
        .with_context(|| format!("无法解析补丁历史 {}", path.display()))?;
    if header.format != HISTORY_FORMAT {
        bail!(
            "补丁历史 {} 的格式版本 {} 不受当前版本支持（当前为 {HISTORY_FORMAT}）",
            path.display(),
            header.format
        );
    }
    serde_json::from_str(text).with_context(|| format!("无法解析补丁历史 {}", path.display()))
}

/// 读取 patch 历史；文件不存在表示不是 Dacite 安装的版本，返回 `None`。
pub async fn read_patch_history(root: &Path, version_name: &str) -> Result<Option<PatchHistory>> {
    let path = patch_history_path(root, version_name);
    match tokio::fs::read_to_string(&path).await {
        Ok(text) => parse_history(&text, &path).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("无法读取补丁历史 {}", path.display())),
    }
}

/// [`read_patch_history`] 的同步版本，给同步初始化的界面代码用。
pub fn read_patch_history_sync(root: &Path, version_name: &str) -> Result<Option<PatchHistory>> {
    let path = patch_history_path(root, version_name);
    match std::fs::read_to_string(&path) {
        Ok(text) => parse_history(&text, &path).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("无法读取补丁历史 {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_is_checked_before_strict_field_parsing() {
        let path = Path::new("patches.json");
        let text = r#"{"format":2,"future_field":true}"#;
        let err = parse_history(text, path).unwrap_err();
        assert!(err.to_string().contains("格式版本 2"), "{err:#}");
    }
}
