//! 同源贪心依赖求解。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::{anyhow, Result};

use crate::installed::InstalledContent;
use crate::model::{ContentType, ProjectRef, ProjectVersion, ProviderId, Relation, RelationKind};
use crate::provider::{Providers, VersionFilter};

/// 递归深度上限，和 visited 一起防止环。
const MAX_DEPTH: usize = 20;

/// 一次求解的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub provider: ProviderId,
    pub kind: ContentType,
    pub roots: Vec<ProjectRef>,
    /// 闭包涉及的版本（含根），按项目去重。
    pub versions: Vec<ProjectVersion>,
    pub missing: Vec<Missing>,
    pub conflicts: Vec<Conflict>,
    pub suggestions: Vec<Relation>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub project: ProjectRef,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub project: ProjectRef,
    pub with: ProjectRef,
    pub kind: RelationKind,
}

impl Relation {
    /// 把关系解析成一个具体版本。
    ///
    /// `versions` 约定按发布时间从新到旧返回，这里取第一个兼容版本。
    /// 钉住的版本即使不满足 filter 也照装，由求解层记警告。
    pub async fn resolve(
        &self,
        providers: &Providers,
        filter: &VersionFilter,
    ) -> Result<ProjectVersion> {
        let provider = providers
            .get(self.project.provider)
            .ok_or_else(|| anyhow!("没有 {} 的内容提供方", self.project.provider.display_name()))?;
        match &self.version {
            Some(id) => provider.version(&self.project.id, id).await,
            None => provider
                .versions(&self.project.id, filter)
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("{} 没有兼容版本", self.project.id)),
        }
    }
}

/// 在一个提供方内求依赖闭包。
///
/// 根 = 调用方给的项目 + 已识别的已装用户项目；只递归 `Required`。
pub async fn resolve(
    providers: &Providers,
    provider_id: ProviderId,
    kind: ContentType,
    roots: &[ProjectRef],
    filter: &VersionFilter,
    installed: &[InstalledContent],
) -> Resolution {
    let mut resolution = Resolution {
        provider: provider_id,
        kind,
        roots: roots.to_vec(),
        versions: Vec::new(),
        missing: Vec::new(),
        conflicts: Vec::new(),
        suggestions: Vec::new(),
        warnings: Vec::new(),
    };
    if providers.get(provider_id).is_none() {
        resolution
            .warnings
            .push(format!("没有 {} 的内容提供方", provider_id.display_name()));
        return resolution;
    }

    // 求解只需要「有没有兼容版本」，不用整页列表。
    let mut filter = filter.clone();
    filter.limit = 1;

    let mut chosen: BTreeMap<ProjectRef, ProjectVersion> = BTreeMap::new();
    let mut queue: VecDeque<(ProjectRef, Option<String>, usize)> = roots
        .iter()
        .cloned()
        .map(|project| (project, None, 0))
        .collect();

    while let Some((project, pinned, depth)) = queue.pop_front() {
        if project.provider != provider_id {
            resolution
                .warnings
                .push(format!("{} 属于其它内容提供方，已跳过", project.id));
            continue;
        }
        if let Some(existing) = chosen.get(&project) {
            if let Some(id) = pinned {
                if existing.id != id {
                    resolution.warnings.push(format!(
                        "{} 被要求不同版本：{} 与 {id}",
                        project.id, existing.id
                    ));
                }
            }
            continue;
        }
        if depth > MAX_DEPTH {
            resolution
                .warnings
                .push(format!("{} 的依赖超过深度上限 {MAX_DEPTH}", project.id));
            continue;
        }

        let relation = Relation {
            project: project.clone(),
            version: pinned.clone(),
            kind: RelationKind::Required,
        };
        match relation.resolve(providers, &filter).await {
            Ok(version) => {
                if pinned.is_some() && !meets(&version, &filter) {
                    resolution.warnings.push(format!(
                        "{} 钉住的版本 {} 不满足当前游戏版本或加载器",
                        project.id, version.version
                    ));
                }
                for relation in &version.relations {
                    if relation.kind != RelationKind::Required {
                        continue;
                    }
                    if relation.project.provider != provider_id {
                        resolution.warnings.push(format!(
                            "{} 的依赖 {} 属于其它内容提供方，已跳过",
                            project.id, relation.project.id
                        ));
                        continue;
                    }
                    queue.push_back((
                        relation.project.clone(),
                        relation.version.clone(),
                        depth + 1,
                    ));
                }
                chosen.insert(project, version);
            }
            Err(err) => resolution.missing.push(Missing {
                project,
                reason: format!("{err:#}"),
            }),
        }
    }

    let installed_projects: BTreeSet<ProjectRef> = installed
        .iter()
        .filter(|item| item.content.kind == kind)
        .filter_map(|item| {
            item.identified
                .as_ref()
                .map(|version| version.project.clone())
        })
        .collect();

    let mut suggested: BTreeSet<ProjectRef> = BTreeSet::new();
    for version in chosen.values() {
        for relation in &version.relations {
            match relation.kind {
                RelationKind::Incompatible => {
                    if chosen.contains_key(&relation.project)
                        || installed_projects.contains(&relation.project)
                    {
                        resolution.conflicts.push(Conflict {
                            project: version.project.clone(),
                            with: relation.project.clone(),
                            kind: relation.kind,
                        });
                    }
                }
                RelationKind::Optional => {
                    if chosen.contains_key(&relation.project)
                        || installed_projects.contains(&relation.project)
                    {
                        continue;
                    }
                    if suggested.insert(relation.project.clone()) {
                        resolution.suggestions.push(relation.clone());
                    }
                }
                RelationKind::Required | RelationKind::Bundled => {}
            }
        }
    }

    resolution.versions = chosen.into_values().collect();
    resolution
}

/// 钉住的版本是否满足当前游戏版本 / 加载器 / 渠道。
fn meets(version: &ProjectVersion, filter: &VersionFilter) -> bool {
    let game = filter.game_version.as_ref().is_none_or(|wanted| {
        version.game_versions.is_empty()
            || version.game_versions.iter().any(|value| value == wanted)
    });
    let loader = filter.loader.as_ref().is_none_or(|wanted| {
        version.loaders.is_empty()
            || version
                .loaders
                .iter()
                .any(|value| value.eq_ignore_ascii_case(wanted))
    });
    let channel = filter
        .channel
        .is_none_or(|wanted| version.channel <= wanted);
    game && loader && channel
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use anyhow::{anyhow, Result};
    use async_trait::async_trait;

    use super::*;
    use crate::model::{Channel, ContentType, HashKind, Loader, PackageFile, ProjectSummary};
    use crate::provider::{Category, IdentifiedFile, Provider, SearchPage, SearchQuery};

    struct Fake {
        versions: BTreeMap<String, Vec<ProjectVersion>>,
    }

    impl Fake {
        fn new(versions: BTreeMap<String, Vec<ProjectVersion>>) -> Self {
            Self { versions }
        }

        fn providers(self) -> Providers {
            Providers::new(vec![(ProviderId::Modrinth, Arc::new(self))])
        }
    }

    #[async_trait]
    impl Provider for Fake {
        async fn search(&self, _query: &SearchQuery) -> Result<SearchPage> {
            Err(anyhow!("测试不搜索"))
        }

        async fn projects(&self, _ids: &[String]) -> Result<Vec<ProjectSummary>> {
            Err(anyhow!("测试不查项目"))
        }

        async fn versions(
            &self,
            project: &str,
            filter: &VersionFilter,
        ) -> Result<Vec<ProjectVersion>> {
            let versions = self
                .versions
                .get(project)
                .ok_or_else(|| anyhow!("没有 {project}"))?;
            Ok(versions
                .iter()
                .filter(|version| {
                    filter
                        .channel
                        .is_none_or(|allowed| version.channel <= allowed)
                })
                .take(filter.limit.max(1) as usize)
                .cloned()
                .collect())
        }

        async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion> {
            self.versions
                .get(project)
                .and_then(|versions| versions.iter().find(|version| version.id == version_id))
                .cloned()
                .ok_or_else(|| anyhow!("没有 {project}@{version_id}"))
        }

        async fn categories(&self, _kind: ContentType) -> Result<Vec<Category>> {
            Err(anyhow!("测试不查分类"))
        }

        async fn loaders(&self, _kind: ContentType) -> Result<Vec<Loader>> {
            Err(anyhow!("测试不查加载器"))
        }

        fn hash_kind(&self) -> HashKind {
            HashKind::Sha1
        }

        async fn identify(&self, _hashes: &[String]) -> Result<Vec<IdentifiedFile>> {
            Err(anyhow!("测试不识别"))
        }
    }

    fn project(id: &str) -> ProjectRef {
        ProjectRef::new(ProviderId::Modrinth, id)
    }

    fn version(id: &str, number: &str) -> ProjectVersion {
        ProjectVersion {
            project: project(id),
            id: format!("{id}-{number}"),
            version: number.to_string(),
            channel: Channel::Release,
            game_versions: vec!["1.20.1".to_string()],
            loaders: vec!["fabric".to_string()],
            relations: Vec::new(),
            files: vec![PackageFile {
                filename: format!("{id}.jar"),
                url: Some("https://example.com".to_string()),
                primary: true,
                size: 1,
                sha1: Some("00".repeat(20)),
                sha512: None,
            }],
        }
    }

    fn requires(
        mut version: ProjectVersion,
        target: ProjectRef,
        pinned: Option<&str>,
    ) -> ProjectVersion {
        version.relations.push(Relation {
            project: target,
            version: pinned.map(str::to_string),
            kind: RelationKind::Required,
        });
        version
    }

    #[tokio::test]
    async fn expands_transitive_required_dependencies() {
        let b = requires(version("b", "1"), project("c"), None);
        let providers = Fake::new(BTreeMap::from([
            (
                "a".to_string(),
                vec![requires(version("a", "1"), project("b"), None)],
            ),
            ("b".to_string(), vec![b]),
            ("c".to_string(), vec![version("c", "1")]),
        ]))
        .providers();

        let resolution = resolve(
            &providers,
            ProviderId::Modrinth,
            ContentType::Mod,
            &[project("a")],
            &VersionFilter::default(),
            &[],
        )
        .await;

        let ids: Vec<_> = resolution
            .versions
            .iter()
            .map(|version| version.project.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
        assert!(resolution.missing.is_empty());
        assert!(resolution.warnings.is_empty());
    }

    #[tokio::test]
    async fn pinned_version_wins_over_newer() {
        let providers = Fake::new(BTreeMap::from([
            (
                "a".to_string(),
                vec![requires(version("a", "1"), project("b"), Some("b-old"))],
            ),
            (
                "b".to_string(),
                vec![version("b", "new"), version("b", "old")],
            ),
        ]))
        .providers();

        let resolution = resolve(
            &providers,
            ProviderId::Modrinth,
            ContentType::Mod,
            &[project("a")],
            &VersionFilter::default(),
            &[],
        )
        .await;

        let b = resolution
            .versions
            .iter()
            .find(|version| version.project.id == "b")
            .unwrap();
        assert_eq!(b.version, "old");
    }

    #[tokio::test]
    async fn missing_dependency_does_not_drop_the_parent() {
        let providers = Fake::new(BTreeMap::from([(
            "a".to_string(),
            vec![requires(version("a", "1"), project("missing"), None)],
        )]))
        .providers();

        let resolution = resolve(
            &providers,
            ProviderId::Modrinth,
            ContentType::Mod,
            &[project("a")],
            &VersionFilter::default(),
            &[],
        )
        .await;

        assert_eq!(resolution.versions.len(), 1);
        assert_eq!(resolution.missing.len(), 1);
        assert_eq!(resolution.missing[0].project.id, "missing");
    }

    #[tokio::test]
    async fn incompatible_with_installed_project_is_reported() {
        let mut a = version("a", "1");
        a.relations.push(Relation {
            project: project("c"),
            version: None,
            kind: RelationKind::Incompatible,
        });
        let providers = Fake::new(BTreeMap::from([("a".to_string(), vec![a])])).providers();
        let installed = vec![InstalledContent {
            content: crate::local::LocalContent {
                path: "c.jar".into(),
                kind: crate::model::ContentType::Mod,
                sha1: "11".repeat(20),
                entries: Vec::new(),
            },
            managed: false,
            identified: Some(version("c", "1")),
        }];

        let resolution = resolve(
            &providers,
            ProviderId::Modrinth,
            ContentType::Mod,
            &[project("a")],
            &VersionFilter::default(),
            &installed,
        )
        .await;

        assert_eq!(resolution.conflicts.len(), 1);
        assert_eq!(resolution.conflicts[0].with.id, "c");
    }

    #[tokio::test]
    async fn installed_projects_of_other_types_are_ignored() {
        let mut a = version("a", "1");
        a.relations.push(Relation {
            project: project("c"),
            version: None,
            kind: RelationKind::Incompatible,
        });
        let providers = Fake::new(BTreeMap::from([("a".to_string(), vec![a])])).providers();
        let installed = vec![InstalledContent {
            content: crate::local::LocalContent {
                path: "c.zip".into(),
                kind: ContentType::ResourcePack,
                sha1: "11".repeat(20),
                entries: Vec::new(),
            },
            managed: false,
            identified: Some(version("c", "1")),
        }];

        let resolution = resolve(
            &providers,
            ProviderId::Modrinth,
            ContentType::Mod,
            &[project("a")],
            &VersionFilter::default(),
            &installed,
        )
        .await;

        assert!(resolution.conflicts.is_empty());
    }

    #[tokio::test]
    async fn conflicting_pins_are_reported() {
        let providers = Fake::new(BTreeMap::from([
            (
                "a".to_string(),
                vec![requires(version("a", "1"), project("b"), Some("b-1"))],
            ),
            (
                "c".to_string(),
                vec![requires(version("c", "1"), project("b"), Some("b-2"))],
            ),
            ("b".to_string(), vec![version("b", "1"), version("b", "2")]),
        ]))
        .providers();

        let resolution = resolve(
            &providers,
            ProviderId::Modrinth,
            ContentType::Mod,
            &[project("a"), project("c")],
            &VersionFilter::default(),
            &[],
        )
        .await;

        assert!(resolution
            .warnings
            .iter()
            .any(|warning| warning.contains("被要求不同版本")));
    }

    #[tokio::test]
    async fn pinned_version_that_misses_the_filter_is_reported() {
        let mut b = version("b", "old");
        b.game_versions = vec!["1.19.2".to_string()];
        let providers = Fake::new(BTreeMap::from([
            (
                "a".to_string(),
                vec![requires(version("a", "1"), project("b"), Some("b-old"))],
            ),
            ("b".to_string(), vec![b]),
        ]))
        .providers();

        let resolution = resolve(
            &providers,
            ProviderId::Modrinth,
            ContentType::Mod,
            &[project("a")],
            &VersionFilter {
                game_version: Some("1.20.1".to_string()),
                ..VersionFilter::default()
            },
            &[],
        )
        .await;

        assert!(resolution
            .warnings
            .iter()
            .any(|warning| warning.contains("不满足当前游戏版本")));
    }
}
