//! 依赖解析：把用户选择的版本加入已选列表，并递归补齐未安装的 Required 依赖。

use std::collections::{HashSet, VecDeque};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};

use crate::contents;
use crate::model::{
    Channel, ContentType, ProjectRef, ProjectSummary, ProjectVersion, Relation, RelationKind,
    VersionSummary,
};
use crate::provider::{Provider, Providers, VersionFilter};

/// 已选定的内容项：项目摘要与选中的版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedContent {
    pub summary: ProjectSummary,
    pub version: VersionSummary,
}

/// 依赖解析队列中的完整版本。
struct ResolvedItem {
    summary: ProjectSummary,
    version: ProjectVersion,
}

/// 一个版本是否兼容当前检索的游戏版本与加载器。
pub fn is_compatible(
    version: &VersionSummary,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> bool {
    if let Some(wanted) = game_version
        && !version.game_versions.is_empty()
        && !version.game_versions.iter().any(|value| value == wanted)
    {
        return false;
    }
    if let Some(wanted) = loader
        && !version.loaders.is_empty()
        && !version
            .loaders
            .iter()
            .any(|loader| loader.id.eq_ignore_ascii_case(wanted))
    {
        return false;
    }
    true
}

/// 本地已装内容的轻量索引：项目身份 + 项目 slug（用于跨平台判断）。
struct InstalledIndex {
    projects: HashSet<ProjectRef>,
    slugs: HashSet<String>,
}

impl InstalledIndex {
    fn contains(&self, project: &ProjectRef, slug: &str) -> bool {
        self.projects.contains(project) || (!slug.is_empty() && self.slugs.contains(slug))
    }
}

async fn load_installed(
    install_dir: &Path,
    kind: ContentType,
    providers: &Providers,
) -> Result<InstalledIndex> {
    let installed = contents::scan_dir(install_dir, kind, providers)
        .await
        .with_context(|| format!("扫描已安装内容失败：{}", install_dir.display()))?;
    let refs: Vec<ProjectRef> = installed
        .iter()
        .flat_map(|item| {
            item.identified
                .iter()
                .map(|version| version.project.clone())
        })
        .collect();
    let projects: HashSet<ProjectRef> = refs.iter().cloned().collect();
    let summaries = providers.projects(&refs).await;
    let slugs = summaries
        .values()
        .map(|summary| summary.slug.clone())
        .filter(|slug| !slug.is_empty())
        .collect();
    Ok(InstalledIndex { projects, slugs })
}

/// 把用户手动选择的版本加入已选列表，并递归补齐未安装的 Required 依赖。
///
/// 选择的版本与给定的游戏版本或加载器不兼容时只加入该版本，不解析依赖。依赖已装在本地
/// （同平台项目 id 或跨平台 slug）时跳过；已经在已选列表里时按发布时间取更新的版本。
/// 结果写回 `selected`。
#[allow(clippy::too_many_arguments)]
pub async fn add_with_dependencies(
    providers: &Providers,
    kind: ContentType,
    install_dir: &Path,
    game_version: Option<&str>,
    loader: Option<&str>,
    selected: &mut Vec<ResolvedContent>,
    summary: ProjectSummary,
    version: ProjectVersion,
    optional_relations: &[Relation],
) -> Result<()> {
    let root = ResolvedContent {
        summary: summary.clone(),
        version: version.summary.clone(),
    };
    if !is_compatible(&version.summary, game_version, loader) {
        upsert_explicit(selected, root);
        return Ok(());
    }

    let installed = load_installed(install_dir, kind, providers).await?;
    upsert_explicit(selected, root);

    let mut queue: VecDeque<ResolvedItem> = VecDeque::from([ResolvedItem { summary, version }]);
    for relation in optional_relations
        .iter()
        .filter(|relation| relation.kind == RelationKind::Optional)
    {
        add_relation_dependency(
            providers,
            &installed,
            game_version,
            loader,
            selected,
            &mut queue,
            relation,
        )
        .await?;
    }
    let mut visited: HashSet<(String, String)> = HashSet::new();
    while let Some(item) = queue.pop_front() {
        let visit_key = (
            project_key(&item.summary.project, &item.summary.slug),
            item.version.id.clone(),
        );
        if !visited.insert(visit_key) {
            continue;
        }
        for relation in item
            .version
            .relations
            .iter()
            .filter(|relation| relation.kind == RelationKind::Required)
        {
            add_relation_dependency(
                providers,
                &installed,
                game_version,
                loader,
                selected,
                &mut queue,
                relation,
            )
            .await?;
        }
    }
    Ok(())
}

async fn add_relation_dependency(
    providers: &Providers,
    installed: &InstalledIndex,
    game_version: Option<&str>,
    loader: Option<&str>,
    selected: &mut Vec<ResolvedContent>,
    queue: &mut VecDeque<ResolvedItem>,
    relation: &Relation,
) -> Result<()> {
    let provider = providers
        .get(relation.project.provider)
        .ok_or_else(|| anyhow!("未注册内容源：{:?}", relation.project.provider))?;
    let dep_summary = providers
        .projects(std::slice::from_ref(&relation.project))
        .await
        .remove(&relation.project)
        .with_context(|| {
            format!(
                "无法获取依赖项目信息：{} ({:?})",
                relation.project.id, relation.project.provider
            )
        })?;
    if installed.contains(&relation.project, &dep_summary.slug) {
        return Ok(());
    }
    let dep_version = resolve_dependency_version(provider, relation, game_version, loader)
        .await
        .with_context(|| format!("解析依赖 {} 的版本失败", dep_summary.name))?;

    let dep = ResolvedContent {
        summary: dep_summary.clone(),
        version: dep_version.summary.clone(),
    };
    match selected
        .iter()
        .position(|existing| matches(existing, &dep.summary.project, &dep.summary.slug))
    {
        Some(index) => {
            if dep.version.published > selected[index].version.published {
                selected[index] = dep;
                queue.push_back(ResolvedItem {
                    summary: dep_summary,
                    version: dep_version,
                });
            }
        }
        None => {
            selected.push(dep);
            queue.push_back(ResolvedItem {
                summary: dep_summary,
                version: dep_version,
            });
        }
    }
    Ok(())
}

/// 用户主动选择的版本：同项目只保留最后一次选择。
fn upsert_explicit(selected: &mut Vec<ResolvedContent>, item: ResolvedContent) {
    match selected
        .iter()
        .position(|existing| matches(existing, &item.summary.project, &item.summary.slug))
    {
        Some(index) => selected[index] = item,
        None => selected.push(item),
    }
}

fn matches(item: &ResolvedContent, project: &ProjectRef, slug: &str) -> bool {
    &item.summary.project == project
        || (!slug.is_empty() && !item.summary.slug.is_empty() && item.summary.slug == slug)
}

/// 依赖版本：平台钉住的版本兼容就用它；否则按 Modrinth App 的规则，在当前游戏版本和
/// 加载器下先取最新正式版，没有正式版再逐档放宽到测试版和内测版。
async fn resolve_dependency_version(
    provider: &dyn Provider,
    relation: &Relation,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> Result<ProjectVersion> {
    if let Some(version_id) = relation.version.as_deref()
        && let Ok(version) = provider.version(&relation.project.id, version_id).await
        && is_compatible(&version.summary, game_version, loader)
    {
        return Ok(version);
    }
    for channel in [Channel::Release, Channel::Beta, Channel::Alpha] {
        let filter = VersionFilter {
            game_version: game_version.map(str::to_string),
            loader: loader.map(str::to_string),
            channel: Some(channel),
            limit: 1,
        };
        let listed = provider
            .versions(&relation.project.id, &filter)
            .await
            .with_context(|| format!("获取项目 {} 的版本列表失败", relation.project.id))?;
        if let Some(picked) = listed.first() {
            return provider
                .version(&relation.project.id, &picked.id)
                .await
                .with_context(|| format!("获取版本 {} 的详细信息失败", picked.id));
        }
    }
    bail!("项目 {} 没有兼容的版本", relation.project.id)
}

fn project_key(project: &ProjectRef, slug: &str) -> String {
    if slug.is_empty() {
        format!("{}:{}", project.id, project.provider.display_name())
    } else {
        slug.to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use anyhow::{Result, anyhow};
    use async_trait::async_trait;
    use time::OffsetDateTime;

    use super::*;
    use crate::model::{
        Category, ContentType, HashKind, IdentifiedVersion, LoaderTag, PackageFile, ProviderId,
    };
    use crate::provider::{HashMatch, Provider, SearchPage, SearchQuery};

    struct FakeProvider {
        projects: HashMap<String, ProjectSummary>,
        versions: HashMap<String, Vec<ProjectVersion>>,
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

        async fn game_versions(&self, project: &str) -> Result<Vec<String>> {
            Ok(self
                .versions
                .get(project)
                .map(|versions| {
                    versions
                        .iter()
                        .flat_map(|version| version.game_versions.iter().cloned())
                        .collect()
                })
                .unwrap_or_default())
        }

        async fn versions(
            &self,
            project: &str,
            filter: &VersionFilter,
        ) -> Result<Vec<VersionSummary>> {
            let mut versions: Vec<VersionSummary> = self
                .versions
                .get(project)
                .into_iter()
                .flatten()
                .filter(|version| {
                    let summary = &version.summary;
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
                .map(|version| version.summary.clone())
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

        async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion> {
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

        async fn categories(&self, _kind: ContentType) -> Result<Vec<Category>> {
            Ok(Vec::new())
        }

        async fn loaders(&self, _kind: ContentType) -> Result<Vec<LoaderTag>> {
            Ok(Vec::new())
        }

        fn hash_kind(&self) -> HashKind {
            HashKind::Sha1
        }

        async fn identify(&self, hashes: &[String]) -> Result<Vec<HashMatch>> {
            Ok(hashes
                .iter()
                .map(|hash| HashMatch {
                    hash: hash.clone(),
                    version: IdentifiedVersion {
                        project: ProjectRef::new(ProviderId::Modrinth, "b"),
                        version: "installed".to_string(),
                    },
                })
                .collect())
        }
    }

    fn summary(id: &str, slug: &str) -> ProjectSummary {
        ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, id),
            slug: slug.to_string(),
            page_url: String::new(),
            name: slug.to_string(),
            description: String::new(),
            categories: Vec::new(),
            loaders: Vec::new(),
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 0,
        }
    }

    fn day(day: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(day * 86_400).unwrap()
    }

    fn version(
        project: &str,
        id: &str,
        channel: Channel,
        published: OffsetDateTime,
        game_versions: &[&str],
        loaders: &[&str],
    ) -> VersionSummary {
        VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, project),
            id: id.to_string(),
            version: id.to_string(),
            display_name: format!("Version {id}"),
            channel,
            published,
            game_versions: game_versions.iter().map(|v| v.to_string()).collect(),
            loaders: loaders
                .iter()
                .map(|loader| LoaderTag::new(*loader, *loader))
                .collect(),
            files: Vec::new(),
        }
    }

    fn dep_version(
        project: &str,
        id: &str,
        channel: Channel,
        published: OffsetDateTime,
        relations: Vec<Relation>,
    ) -> ProjectVersion {
        VersionSummary {
            files: vec![PackageFile {
                filename: format!("{id}.jar"),
                url: Some(format!("https://example.com/{id}.jar")),
                primary: true,
                size: 1,
                sha1: None,
                sha512: None,
            }],
            ..version(project, id, channel, published, &["1.21.1"], &["fabric"])
        }
        .with_relations(relations)
    }

    fn fake_providers(projects: Vec<ProjectSummary>, versions: Vec<ProjectVersion>) -> Providers {
        let mut project_map = HashMap::new();
        for project in projects {
            project_map.insert(project.project.id.clone(), project);
        }
        let mut version_map: HashMap<String, Vec<ProjectVersion>> = HashMap::new();
        for version in versions {
            version_map
                .entry(version.project.id.clone())
                .or_default()
                .push(version);
        }
        Providers::new(vec![(
            ProviderId::Modrinth,
            Arc::new(FakeProvider {
                projects: project_map,
                versions: version_map,
            }),
        )])
    }

    fn temp_install_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dmcl-content-resolve-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        dir
    }

    #[test]
    fn explicit_selection_replaces_the_same_project_across_providers_by_slug() {
        let mut selected = Vec::new();
        upsert_explicit(
            &mut selected,
            ResolvedContent {
                summary: summary("a", "sodium"),
                version: version("a", "old", Channel::Release, day(0), &[], &[]),
            },
        );

        upsert_explicit(
            &mut selected,
            ResolvedContent {
                summary: ProjectSummary {
                    project: ProjectRef::new(ProviderId::CurseForge, "7"),
                    ..summary("a", "sodium")
                },
                version: version("7", "new", Channel::Release, day(0), &[], &[]),
            },
        );

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].summary.project.id, "7");
        assert_eq!(selected[0].version.id, "new");
    }

    #[test]
    fn compatibility_treats_empty_lists_as_unrestricted() {
        let v = version("p", "1", Channel::Release, day(0), &["1.21.1"], &["fabric"]);
        assert!(is_compatible(&v, Some("1.21.1"), Some("fabric")));
        assert!(!is_compatible(&v, Some("1.20.1"), Some("fabric")));
        assert!(!is_compatible(&v, Some("1.21.1"), Some("forge")));

        let empty = version("p", "2", Channel::Release, day(0), &[], &[]);
        assert!(is_compatible(&empty, Some("1.20.1"), Some("forge")));
    }

    #[tokio::test]
    async fn recursion_updates_pending_with_newer_dependency_version() {
        let mut root_summary = summary("a", "root");
        root_summary.name = "Root".to_string();
        let mut dep_summary = summary("b", "dep");
        dep_summary.name = "Dep".to_string();
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: None,
            kind: RelationKind::Required,
        };
        let root_v = dep_version("a", "a-v", Channel::Release, day(1), vec![relation]);
        let dep_old = dep_version("b", "b-old", Channel::Release, day(2), vec![]);
        let dep_new = dep_version("b", "b-new", Channel::Release, day(3), vec![]);
        let providers = fake_providers(
            vec![root_summary.clone(), dep_summary.clone()],
            vec![root_v.clone(), dep_old, dep_new],
        );
        let dir = temp_install_dir("newer");
        let mut selected = vec![ResolvedContent {
            summary: dep_summary,
            version: version("b", "b-old", Channel::Release, day(1), &[], &[]),
        }];

        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            root_summary,
            root_v,
            &[],
        )
        .await
        .unwrap();

        assert_eq!(selected.len(), 2);
        assert!(selected.iter().any(|item| item.summary.project.id == "a"));
        let dep = selected
            .iter()
            .find(|item| item.summary.project.id == "b")
            .unwrap();
        assert_eq!(dep.version.id, "b-new");
        assert_eq!(dep.version.published, day(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn optional_relation_is_added_only_when_selected() {
        let root_summary = summary("a", "root");
        let dep_summary = summary("b", "dep");
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: None,
            kind: RelationKind::Optional,
        };
        let root_v = dep_version("a", "a-v", Channel::Release, day(1), vec![relation.clone()]);
        let dep_v = dep_version("b", "b-v", Channel::Release, day(2), vec![]);
        let providers = fake_providers(
            vec![root_summary.clone(), dep_summary],
            vec![root_v.clone(), dep_v],
        );
        let dir = temp_install_dir("optional");

        let mut selected = Vec::new();
        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            root_summary.clone(),
            root_v.clone(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(selected.len(), 1);

        let mut selected = Vec::new();
        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            root_summary,
            root_v,
            &[relation],
        )
        .await
        .unwrap();
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().any(|item| item.summary.project.id == "b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn recursion_skips_installed_dependency_matched_by_slug() {
        let root_summary = summary("a", "root");
        let dep_summary = summary("b", "dep");
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: None,
            kind: RelationKind::Required,
        };
        let root_v = dep_version("a", "a-v", Channel::Release, day(1), vec![relation]);
        let dep_v = dep_version("b", "b-v", Channel::Release, day(2), vec![]);
        let providers = fake_providers(
            vec![root_summary.clone(), dep_summary],
            vec![root_v.clone(), dep_v],
        );
        let dir = temp_install_dir("installed");
        std::fs::write(dir.join("mods").join("dep.jar"), b"installed bytes").unwrap();
        let mut selected = Vec::new();

        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir.join("mods"),
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            root_summary,
            root_v,
            &[],
        )
        .await
        .unwrap();

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].summary.project.id, "a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn incompatible_root_skips_dependency_resolution() {
        let incompatible_cases = [("1.20.1", "fabric"), ("1.21.1", "forge")];
        for (index, (game_version, loader)) in incompatible_cases.into_iter().enumerate() {
            let root_summary = summary("a", "root");
            let dep_summary = summary("b", "dep");
            let required = Relation {
                project: ProjectRef::new(ProviderId::Modrinth, "b"),
                version: None,
                kind: RelationKind::Required,
            };
            let optional = Relation {
                project: ProjectRef::new(ProviderId::Modrinth, "c"),
                version: None,
                kind: RelationKind::Optional,
            };
            let root_v = dep_version(
                "a",
                "a-v",
                Channel::Release,
                day(1),
                vec![required, optional.clone()],
            );
            let dep_v = dep_version("b", "b-v", Channel::Release, day(2), vec![]);
            let providers = fake_providers(
                vec![root_summary.clone(), dep_summary],
                vec![root_v.clone(), dep_v],
            );
            let dir = temp_install_dir(&format!("incompatible-{index}"));
            let mut selected = Vec::new();

            add_with_dependencies(
                &providers,
                ContentType::Mod,
                &dir,
                Some(game_version),
                Some(loader),
                &mut selected,
                root_summary,
                root_v,
                &[optional],
            )
            .await
            .unwrap();

            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].summary.project.id, "a");
            assert_eq!(selected[0].version.id, "a-v");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn dependency_version_prefers_latest_release_then_widens_channel() {
        let cases = [
            (
                vec![
                    dep_version("b", "b-release", Channel::Release, day(10), vec![]),
                    dep_version("b", "b-beta", Channel::Beta, day(11), vec![]),
                    dep_version("b", "b-alpha", Channel::Alpha, day(12), vec![]),
                ],
                "b-release",
            ),
            (
                vec![
                    dep_version("b", "b-beta", Channel::Beta, day(11), vec![]),
                    dep_version("b", "b-alpha", Channel::Alpha, day(12), vec![]),
                ],
                "b-beta",
            ),
            (
                vec![dep_version("b", "b-alpha", Channel::Alpha, day(12), vec![])],
                "b-alpha",
            ),
        ];

        for (index, (dep_versions, expected)) in cases.into_iter().enumerate() {
            let root_summary = summary("a", "root");
            let dep_summary = summary("b", "dep");
            let relation = Relation {
                project: ProjectRef::new(ProviderId::Modrinth, "b"),
                version: None,
                kind: RelationKind::Required,
            };
            let root_v = dep_version("a", "a-v", Channel::Release, day(1), vec![relation]);
            let versions = std::iter::once(root_v.clone())
                .chain(dep_versions)
                .collect();
            let providers = fake_providers(vec![root_summary.clone(), dep_summary], versions);
            let dir = temp_install_dir(&format!("channel-{index}"));
            let mut selected = Vec::new();

            add_with_dependencies(
                &providers,
                ContentType::Mod,
                &dir,
                Some("1.21.1"),
                Some("fabric"),
                &mut selected,
                root_summary,
                root_v,
                &[],
            )
            .await
            .unwrap();

            let dep = selected
                .iter()
                .find(|item| item.summary.project.id == "b")
                .unwrap();
            assert_eq!(dep.version.id, expected);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn pinned_compatible_version_wins_and_incompatible_pinned_falls_back() {
        let root_summary = summary("a", "root");
        let dep_summary = summary("b", "dep");
        let relation = |version: &str| Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: Some(version.to_string()),
            kind: RelationKind::Required,
        };
        let root_v = dep_version(
            "a",
            "a-v",
            Channel::Release,
            day(1),
            vec![relation("b-pinned")],
        );
        let providers = fake_providers(
            vec![root_summary.clone(), dep_summary.clone()],
            vec![
                root_v.clone(),
                dep_version("b", "b-pinned", Channel::Release, day(2), vec![]),
                dep_version("b", "b-newer", Channel::Release, day(3), vec![]),
            ],
        );
        let dir = temp_install_dir("pinned");
        let mut selected = Vec::new();

        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            root_summary.clone(),
            root_v,
            &[],
        )
        .await
        .unwrap();
        let dep = selected
            .iter()
            .find(|item| item.summary.project.id == "b")
            .unwrap();
        assert_eq!(dep.version.id, "b-pinned");

        let root_v = dep_version(
            "a",
            "a-v2",
            Channel::Release,
            day(4),
            vec![relation("b-incompatible")],
        );
        let incompatible = version(
            "b",
            "b-incompatible",
            Channel::Release,
            day(5),
            &["1.20.1"],
            &["fabric"],
        )
        .with_relations(Vec::new());
        let compatible = dep_version("b", "b-compatible", Channel::Release, day(4), vec![]);
        let providers = fake_providers(
            vec![root_summary.clone(), dep_summary],
            vec![root_v.clone(), incompatible, compatible],
        );
        let mut selected = Vec::new();

        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            root_summary,
            root_v,
            &[],
        )
        .await
        .unwrap();
        let dep = selected
            .iter()
            .find(|item| item.summary.project.id == "b")
            .unwrap();
        assert_eq!(dep.version.id, "b-compatible");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
