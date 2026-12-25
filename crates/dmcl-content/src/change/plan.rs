//! 执行计划：由当前状态与目标图生成待下载目标与待清理旧文件。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use super::graph::{DesiredGraph, Node, NodeId};
use super::state::{CurrentState, InstalledFile};

/// 确认后生成的执行计划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyPlan {
    /// 待下载的目标节点（按 `NodeId` 从图取版本）与落盘路径。
    pub downloads: Vec<(NodeId, PathBuf)>,
    /// 下载全部成功后要删除的旧文件。
    pub cleanup: Vec<PathBuf>,
}

impl ApplyPlan {
    pub fn is_empty(&self) -> bool {
        self.downloads.is_empty()
    }

    /// 从当前状态与目标图生成执行计划；冲突直接返回错误。
    pub fn build(current: &CurrentState, graph: &DesiredGraph, install_dir: &Path) -> Result<Self> {
        struct Planned {
            node: NodeId,
            target: PathBuf,
            own_old_keys: HashSet<String>,
            cleanup: Vec<PathBuf>,
        }

        let mut planned = Vec::new();
        let mut target_keys = HashSet::new();
        for (index, node) in graph.nodes.iter().enumerate() {
            let id = NodeId(index);
            if current.action(&node.slug, &node.version).is_none() {
                continue;
            }
            let file = node
                .version
                .primary_file()
                .ok_or_else(|| anyhow!("{} 没有可下载的文件", title_of(node)))?;
            if file.url.as_deref().is_none_or(|url| url.trim().is_empty()) {
                bail!("{} 的文件没有可用下载地址", title_of(node));
            }
            let name = safe_file_name(&file.filename)
                .with_context(|| format!("{} 的文件名不合法", title_of(node)))?;
            let old_files: &[InstalledFile] = current
                .projects
                .get(&node.slug)
                .map(|installed| installed.files.as_slice())
                .unwrap_or(&[]);
            let disabled = !old_files.is_empty() && old_files.iter().all(|file| file.disabled);
            let filename = if disabled {
                format!("{name}.disabled")
            } else {
                name.to_string()
            };
            let target = install_dir.join(filename);
            let target_key = path_key(&target);
            if !target_keys.insert(target_key.clone()) {
                bail!("多个目标会保存到同一路径：{}", target.display());
            }
            let own_old_keys: HashSet<String> =
                old_files.iter().map(|file| path_key(&file.path)).collect();
            let cleanup: Vec<PathBuf> = old_files
                .iter()
                .filter(|file| path_key(&file.path) != target_key)
                .map(|file| file.path.clone())
                .collect();
            planned.push(Planned {
                node: id,
                target,
                own_old_keys,
                cleanup,
            });
        }

        let cleanup_keys: HashSet<String> = planned
            .iter()
            .flat_map(|plan| plan.cleanup.iter().map(|path| path_key(path)))
            .collect();
        let unknown_keys: HashSet<String> = current
            .unknown_paths
            .iter()
            .map(|path| path_key(path))
            .collect();
        for plan in &planned {
            let target_key = path_key(&plan.target);
            if cleanup_keys.contains(&target_key) {
                bail!("目标与待清理旧文件冲突：{}", plan.target.display());
            }
            if unknown_keys.contains(&target_key) {
                bail!("目标会覆盖无法识别的文件：{}", plan.target.display());
            }
            if std::fs::symlink_metadata(&plan.target).is_ok()
                && !plan.own_old_keys.contains(&target_key)
            {
                bail!("目标已存在：{}", plan.target.display());
            }
        }

        let downloads = planned
            .iter()
            .map(|plan| (plan.node, plan.target.clone()))
            .collect();
        let cleanup = planned.into_iter().flat_map(|plan| plan.cleanup).collect();
        Ok(Self { downloads, cleanup })
    }
}

fn title_of(node: &Node) -> &str {
    node.slug.as_str()
}

/// 目标路径查重键：Windows / macOS 文件系统大小写通常不敏感。
fn path_key(path: &Path) -> String {
    let key = path.to_string_lossy().into_owned();
    #[cfg(any(windows, target_os = "macos"))]
    {
        key.to_lowercase()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        key
    }
}

fn safe_file_name(filename: &str) -> Result<&str> {
    let path = Path::new(filename);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(name)), None) if !filename.is_empty() => {
            name.to_str().ok_or_else(|| anyhow!("文件名不是有效 UTF-8"))
        }
        _ => bail!("文件名不能包含路径：{filename}"),
    }
}
