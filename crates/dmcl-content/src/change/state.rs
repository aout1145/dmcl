//! 当前状态：扫描内容目录、按 slug 聚合已装文件与差异动作判定。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use anyhow::{Context, Result};
use time::OffsetDateTime;

use crate::model::{ContentType, ProjectRef, ProjectSummary, ProjectVersion, VersionSummary};
use crate::provider::Providers;

/// 一次更改操作的上下文。
#[derive(Clone)]
pub struct ChangeContext {
    pub providers: Providers,
    pub kind: ContentType,
    pub install_dir: PathBuf,
    pub game_version: Option<String>,
    pub loader: Option<String>,
}

impl std::fmt::Debug for ChangeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeContext")
            .field("kind", &self.kind)
            .field("install_dir", &self.install_dir)
            .field("game_version", &self.game_version)
            .field("loader", &self.loader)
            .finish()
    }
}

/// 打开对话框时的初始根项目：项目摘要与选中的版本摘要。
#[derive(Debug, Clone)]
pub struct ChangeRoot {
    pub summary: ProjectSummary,
    pub version: VersionSummary,
}

/// 当前实际状态：按非空 slug 跨平台聚合的已装文件。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CurrentState {
    pub projects: BTreeMap<String, Installed>,
    /// 未识别到任何平台项目的路径；不删除，只参与目标路径冲突检查。
    pub unknown_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub summary: Option<ProjectSummary>,
    pub files: Vec<InstalledFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledFile {
    /// 识别到该文件的平台项目。
    pub project: ProjectRef,
    pub path: PathBuf,
    pub disabled: bool,
    /// 当前本地文件内容的 SHA-1；用于跨平台判断是否为同一份文件。
    pub sha1: String,
    pub version_id: String,
    pub version_label: Option<String>,
    /// 旧版本的发布时间；比较升级/降级时懒加载。
    pub published: Option<OffsetDateTime>,
}

/// 节点差异展示用的动作；不区分动作类型地生成执行计划。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeAction {
    New,
    Upgrade,
    Downgrade,
    Replace,
}

impl CurrentState {
    /// 扫描内容目录并按 slug 聚合已识别内容；摘要与哈希复用提供方和全局缓存。
    pub async fn scan(context: &ChangeContext) -> Result<Self> {
        let contents = crate::local::list_content_hashes(&context.install_dir, context.kind)
            .await
            .with_context(|| format!("扫描内容目录失败：{}", context.install_dir.display()))?;
        let hashable: Vec<PathBuf> = contents
            .iter()
            .filter(|(_, sha1)| !sha1.is_empty())
            .map(|(path, _)| path.clone())
            .collect();
        let mut identified = if hashable.is_empty() {
            HashMap::new()
        } else {
            context
                .providers
                .identify(&context.providers.ids(), &hashable)
                .await
        };
        let projects: Vec<ProjectRef> = identified
            .values()
            .flatten()
            .map(|version| version.project.clone())
            .collect();
        let summaries = context
            .providers
            .projects(&projects)
            .await
            .context("获取项目摘要失败")?;

        let mut state = Self::default();
        for (path, sha1) in contents {
            let found = if sha1.is_empty() {
                Vec::new()
            } else {
                identified.remove(&path).unwrap_or_default()
            };
            let found = found.iter().find_map(|primary| {
                let summary = summaries
                    .get(&primary.project)
                    .filter(|summary| !summary.slug.trim().is_empty())?;
                Some((primary, summary))
            });
            let Some((primary, summary)) = found else {
                state.unknown_paths.push(path);
                continue;
            };
            let file = InstalledFile {
                project: primary.project.clone(),
                path: path.clone(),
                disabled: crate::local::disabled_path(&path),
                sha1,
                version_id: primary.id.clone(),
                version_label: primary.version.clone(),
                published: None,
            };
            let entry = state
                .projects
                .entry(summary.slug.clone())
                .or_insert_with(|| Installed {
                    summary: Some(summary.clone()),
                    files: Vec::new(),
                });
            if entry.summary.is_none() {
                entry.summary = Some(summary.clone());
            }
            entry.files.push(file);
        }
        state.unknown_paths.sort();
        Ok(state)
    }

    /// 比较当前状态与图节点的目标版本；完全相同返回 `None`。
    pub fn action(&self, slug: &str, version: &ProjectVersion) -> Option<ChangeAction> {
        let target = &version.summary;
        let Some(installed) = self.projects.get(slug) else {
            return Some(ChangeAction::New);
        };
        if installed.files.len() == 1 {
            let file = &installed.files[0];
            if installed_file_same_version(file, target) {
                return None;
            }
        } else {
            // 多个文件（重复或跨平台）需要整理成一份目标文件。
            return Some(ChangeAction::Replace);
        }
        let Some(old) = installed.files.first() else {
            return Some(ChangeAction::New);
        };
        match old.published {
            Some(published) if target.published > published => Some(ChangeAction::Upgrade),
            Some(published) if target.published < published => Some(ChangeAction::Downgrade),
            _ => Some(ChangeAction::Replace),
        }
    }
}

fn installed_file_same_version(file: &InstalledFile, target: &VersionSummary) -> bool {
    if file.project == target.project
        && (file.version_id == target.id
            || file
                .version_label
                .as_deref()
                .zip(target.version.as_deref())
                .is_some_and(|(left, right)| {
                    !left.trim().is_empty() && left.trim().eq_ignore_ascii_case(right.trim())
                }))
    {
        return true;
    }
    let Some(target_file) = target.primary_file() else {
        return false;
    };
    let local = file.sha1.trim();
    let Some(remote) = target_file
        .sha1
        .as_deref()
        .map(str::trim)
        .filter(|hash| !hash.is_empty())
    else {
        return false;
    };
    !local.is_empty() && local.eq_ignore_ascii_case(remote)
}
