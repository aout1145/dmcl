//! 本地内容升级检查：只判断候选项目是否有新的兼容版本，返回根候选。
//!
//! 单个候选的检查与结果汇总分开，调用方可以把每个候选放进独立任务并行执行；依赖解析、
//! 跨平台同 slug 候选合并、目标路径与清理都由统一的 [`crate::ChangeSession`] 完成。

use anyhow::{Context, Result, anyhow, bail};

use crate::model::{IdentifiedVersion, ProjectSummary, VersionSummary};
use crate::provider::Providers;

/// 升级检查共用的查询上下文。
#[derive(Clone, Copy)]
pub struct UpgradeContext<'a> {
    pub providers: &'a Providers,
    pub game_version: Option<&'a str>,
    pub loader: Option<&'a str>,
}

/// 一个待检查升级的本地内容项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeCandidate {
    pub identified: IdentifiedVersion,
    pub summary: Option<ProjectSummary>,
    pub title: String,
}

impl UpgradeCandidate {
    /// 展示用名称：优先项目名，其次本地标题。
    pub fn display_title(&self) -> String {
        display_title(&self.title, self.summary.as_ref())
    }
}

/// 检查通过且有新版本的根项目：最新兼容版本摘要交给统一图解析完整版本与依赖。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeRootCandidate {
    pub summary: ProjectSummary,
    pub version: VersionSummary,
}

/// 单个候选的检查结果；失败原因留给调用方统一汇总。
#[derive(Debug, Clone)]
pub struct CandidateCheck {
    pub title: String,
    pub outcome: Result<Option<UpgradeRootCandidate>, String>,
}

/// 一次检查更新的结果：根候选与逐项失败原因。
#[derive(Debug, Clone)]
pub struct UpgradeCheck {
    pub roots: Vec<UpgradeRootCandidate>,
    pub checks: usize,
    pub errors: Vec<String>,
    /// 检查时识别的实例游戏版本与加载器，供统一图会话解析依赖。
    pub game_version: Option<String>,
    pub loader: Option<String>,
}

/// 汇总各候选的检查结果；同 slug 的跨平台根候选保留，由统一图合并。
pub fn collect_upgrades(
    outcomes: Vec<CandidateCheck>,
    context: &UpgradeContext<'_>,
) -> UpgradeCheck {
    let checks = outcomes.len();
    let mut roots = Vec::new();
    let mut errors = Vec::new();
    for outcome in outcomes {
        match outcome.outcome {
            Err(err) => errors.push(format!("{}：{err}", outcome.title)),
            Ok(None) => {}
            Ok(Some(root)) => roots.push(root),
        }
    }
    UpgradeCheck {
        roots,
        checks,
        errors,
        game_version: context.game_version.map(str::to_owned),
        loader: context.loader.map(str::to_owned),
    }
}

/// 检查单个候选是否有新版本；没有可在线升级的新版本时返回 `Ok(None)`。
///
/// `latest` 已由调用方查到时直接传入，避免重复请求版本列表。失败原因不包含标题前缀，
/// 由 [`collect_upgrades`] 统一拼成逐项错误。
pub async fn check_candidate(
    context: &UpgradeContext<'_>,
    candidate: UpgradeCandidate,
    latest: Option<VersionSummary>,
) -> CandidateCheck {
    let title = candidate.display_title();
    let outcome = inspect_candidate(context, candidate, latest)
        .await
        .map_err(|err| format_error(&err));
    CandidateCheck { title, outcome }
}

async fn inspect_candidate(
    context: &UpgradeContext<'_>,
    candidate: UpgradeCandidate,
    latest: Option<VersionSummary>,
) -> Result<Option<UpgradeRootCandidate>> {
    let UpgradeCandidate {
        identified,
        summary,
        ..
    } = candidate;
    let project = identified.project.clone();
    if !context.providers.ids().contains(&project.provider) {
        bail!("未注册内容源 {}", project.provider.display_name());
    }
    let latest = match latest {
        Some(latest) => latest,
        None => {
            let Some(latest) = context
                .providers
                .latest_version(&project, context.game_version, context.loader)
                .await
                .with_context(|| format!("获取项目 {} 的版本列表失败", project.id))?
            else {
                bail!("没有兼容当前版本的可用版本");
            };
            latest
        }
    };
    if identified.matches(&latest) {
        return Ok(None);
    }
    let summary = match summary {
        Some(summary) if summary.project == project => summary,
        _ => context
            .providers
            .projects(std::slice::from_ref(&project))
            .await
            .with_context(|| format!("获取项目 {} 的信息失败", project.id))?
            .remove(&project)
            .ok_or_else(|| anyhow!("无法获取项目信息"))?,
    };
    if summary.slug.trim().is_empty() {
        bail!("项目 {} 缺少有效的 slug", project.id);
    }
    Ok(Some(UpgradeRootCandidate {
        summary,
        version: latest,
    }))
}

fn display_title(title: &str, summary: Option<&ProjectSummary>) -> String {
    if let Some(summary) = summary
        && !summary.name.trim().is_empty()
    {
        return summary.name.clone();
    }
    if title.trim().is_empty() {
        "未知内容".to_string()
    } else {
        title.to_string()
    }
}

fn format_error(err: &anyhow::Error) -> String {
    format!("{err:#}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;

    use async_trait::async_trait;
    use time::OffsetDateTime;

    use std::path::PathBuf;

    use crate::model::{
        Channel, ContentType, LoaderTag, PackageFile, ProjectRef, ProviderId, Relation,
        VersionSummary,
    };
    use crate::provider::{
        Identifier, Provider, ProviderOptions, Providers, SearchPage, SearchQuery, VersionFilter,
    };

    struct FakeProvider {
        projects: HashMap<String, ProjectSummary>,
        versions: HashMap<String, Vec<crate::model::ProjectVersion>>,
    }

    #[async_trait]
    impl Provider for FakeProvider {
        async fn search(&self, _query: &SearchQuery) -> Result<SearchPage> {
            Ok(SearchPage {
                items: Vec::new(),
                total: None,
            })
        }

        async fn projects(&self, ids: &[String]) -> Result<Vec<ProjectSummary>> {
            Ok(ids
                .iter()
                .filter_map(|id| self.projects.get(id).cloned())
                .collect())
        }

        async fn game_versions(&self, _project: &str) -> Result<Vec<String>> {
            Ok(Vec::new())
        }

        async fn version_summaries(
            &self,
            project: &str,
            filter: &VersionFilter,
        ) -> Result<Vec<VersionSummary>> {
            let mut versions: Vec<VersionSummary> = self
                .versions
                .get(project)
                .into_iter()
                .flatten()
                .map(|version| version.summary.clone())
                .filter(|summary| {
                    filter
                        .channel
                        .is_none_or(|allowed| summary.channel <= allowed)
                        && filter.game_version.as_ref().is_none_or(|wanted| {
                            summary.game_versions.is_empty()
                                || summary.game_versions.iter().any(|value| value == wanted)
                        })
                        && filter.loader.as_ref().is_none_or(|wanted| {
                            summary.loaders.is_empty()
                                || summary
                                    .loaders
                                    .iter()
                                    .any(|loader| loader.id.eq_ignore_ascii_case(wanted))
                        })
                })
                .collect();
            versions.sort_by(|left, right| {
                right
                    .published
                    .cmp(&left.published)
                    .then_with(|| right.id.cmp(&left.id))
            });
            versions.truncate(filter.limit.max(1) as usize);
            Ok(versions)
        }

        async fn version(
            &self,
            project: &str,
            version_id: &str,
        ) -> Result<crate::model::ProjectVersion> {
            self.versions
                .get(project)
                .and_then(|versions| versions.iter().find(|version| version.id == version_id))
                .cloned()
                .ok_or_else(|| anyhow!("missing version"))
        }

        fn version_page_url(
            &self,
            _project: &ProjectSummary,
            _version: &VersionSummary,
        ) -> Option<String> {
            None
        }

        async fn options(&self, _kind: ContentType) -> Result<ProviderOptions> {
            Ok(ProviderOptions::default())
        }
    }

    #[async_trait]
    impl Identifier for FakeProvider {
        async fn identify(
            &self,
            _paths: &[PathBuf],
        ) -> Result<HashMap<PathBuf, IdentifiedVersion>> {
            Ok(HashMap::new())
        }
    }

    fn summary(id: &str) -> ProjectSummary {
        ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, id),
            slug: id.to_string(),
            page_url: String::new(),
            name: format!("Project {id}"),
            description: String::new(),
            categories: Vec::new(),
            loaders: Vec::new(),
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 0,
        }
    }

    fn project_version(id: &str, version_id: &str) -> crate::model::ProjectVersion {
        VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, id),
            id: version_id.to_string(),
            version: Some(version_id.to_string()),
            display_name: format!("Version {version_id}"),
            channel: Channel::Release,
            published: OffsetDateTime::from_unix_timestamp(100).unwrap(),
            game_versions: vec!["1.21.1".to_string()],
            loaders: vec![LoaderTag::new("fabric", "Fabric")],
            files: vec![PackageFile {
                filename: format!("{id}-{version_id}.jar"),
                url: Some(format!("https://example.com/{id}-{version_id}.jar")),
                primary: true,
                size: 1,
                sha1: None,
                sha512: None,
            }],
        }
        .with_relations(Vec::<Relation>::new())
    }

    fn providers() -> Providers {
        let projects = HashMap::from([("a".to_string(), summary("a"))]);
        let versions = HashMap::from([("a".to_string(), vec![project_version("a", "2")])]);
        Providers::from_provider_entries(vec![(
            ProviderId::Modrinth,
            Arc::new(FakeProvider { projects, versions }),
        )])
    }

    fn candidate(installed: &str) -> UpgradeCandidate {
        UpgradeCandidate {
            identified: IdentifiedVersion {
                project: ProjectRef::new(ProviderId::Modrinth, "a"),
                id: installed.to_string(),
                version: Some(installed.to_string()),
            },
            summary: Some(summary("a")),
            title: "a".to_string(),
        }
    }

    #[tokio::test]
    async fn check_candidate_returns_root_candidate_without_dependency_plan() {
        let providers = providers();
        let context = UpgradeContext {
            providers: &providers,
            game_version: Some("1.21.1"),
            loader: Some("fabric"),
        };
        let check = check_candidate(&context, candidate("1"), None).await;
        assert_eq!(
            check.outcome.as_ref().unwrap().as_ref().unwrap().version.id,
            "2"
        );
        let check = collect_upgrades(vec![check], &context);
        assert_eq!(check.roots.len(), 1);
        assert!(check.errors.is_empty());
        assert_eq!(check.game_version.as_deref(), Some("1.21.1"));
        assert_eq!(check.loader.as_deref(), Some("fabric"));
    }

    #[tokio::test]
    async fn latest_matching_version_is_skipped() {
        let providers = providers();
        let context = UpgradeContext {
            providers: &providers,
            game_version: Some("1.21.1"),
            loader: Some("fabric"),
        };
        let check = check_candidate(&context, candidate("2"), None).await;
        assert!(check.outcome.unwrap().is_none());
    }
}
