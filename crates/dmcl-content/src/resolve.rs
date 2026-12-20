//! 依赖解析：把用户选择的版本加入已选列表，并递归补齐未安装的 Required 依赖。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::contents;
use crate::model::{
    ContentType, ProjectRef, ProjectSummary, ProjectVersion, ProviderId, Relation, RelationKind,
    VersionSummary,
};
use crate::provider::Providers;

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

/// 依赖解析和升级检查共用的目标描述。
#[derive(Clone, Copy)]
pub struct ContentContext<'a> {
    pub providers: &'a Providers,
    pub kind: ContentType,
    pub install_dir: &'a Path,
    pub game_version: Option<&'a str>,
    pub loader: Option<&'a str>,
}

/// 只识别 `needed_providers` 的已装文件，返回已安装项目集合；依赖图不会跨平台，其他平台的
/// 网络请求不该拖住解析。
async fn scan_installed(
    providers: &Providers,
    install_dir: &Path,
    kind: ContentType,
    prefetch: &[ProjectRef],
    needed_providers: &[ProviderId],
) -> Result<(HashSet<ProjectRef>, HashMap<ProjectRef, ProjectSummary>)> {
    let (identified, summaries) = tokio::join!(
        contents::identify_dir(install_dir, kind, providers, needed_providers),
        providers.projects(prefetch),
    );
    let identified =
        identified.with_context(|| format!("扫描已安装内容失败：{}", install_dir.display()))?;
    let projects = identified
        .into_values()
        .flatten()
        .map(|version| version.project)
        .collect();
    Ok((projects, summaries))
}

type DependencyKey = (ProjectRef, Option<String>);

/// 单次依赖解析会话：缓存项目摘要和已解析版本，并补齐 Required 依赖。
pub struct Resolver<'a> {
    pub context: ContentContext<'a>,
    pub concurrency: usize,
    summaries: HashMap<ProjectRef, ProjectSummary>,
    resolved: HashMap<DependencyKey, (ProjectSummary, ProjectVersion)>,
    permits: Arc<Semaphore>,
}

impl<'a> Resolver<'a> {
    pub fn new(context: ContentContext<'a>, concurrency: usize) -> Self {
        Self {
            context,
            concurrency,
            summaries: HashMap::new(),
            resolved: HashMap::new(),
            permits: Arc::new(Semaphore::new(concurrency.max(1))),
        }
    }

    /// 把用户手动选择的版本加入已选列表，并递归补齐未安装的 Required 依赖。
    ///
    /// 选择的版本与给定的游戏版本或加载器不兼容时只加入该版本，不解析依赖；没有
    /// Required 依赖且没有可选依赖时也不扫描已装目录。结果写回 `selected`。
    pub async fn add(
        &mut self,
        selected: &mut Vec<ResolvedContent>,
        summary: ProjectSummary,
        version: ProjectVersion,
        optional: &[Relation],
    ) -> Result<()> {
        let context = self.context;
        if !version
            .summary
            .is_compatible(context.game_version, context.loader)
        {
            let root = ResolvedContent {
                summary,
                version: version.summary,
            };
            upsert_explicit(selected, root);
            return Ok(());
        }

        let optional: Vec<Relation> = optional
            .iter()
            .filter(|relation| relation.kind == RelationKind::Optional)
            .cloned()
            .collect();
        let has_required = version
            .relations
            .iter()
            .any(|relation| relation.kind == RelationKind::Required);
        if !has_required && optional.is_empty() {
            let root = ResolvedContent {
                summary,
                version: version.summary,
            };
            upsert_explicit(selected, root);
            return Ok(());
        }

        // 本地扫描与根版本直接声明的依赖摘要并行请求，少等一个串行网络往返；
        // 根依赖与已装项目的摘要合并后再按缺失补齐，避免重复请求。
        let prefetch: Vec<ProjectRef> = version
            .relations
            .iter()
            .filter(|relation| relation.kind == RelationKind::Required)
            .chain(&optional)
            .map(|relation| relation.project.clone())
            .collect();
        let mut needed_providers = vec![summary.project.provider];
        for project in &prefetch {
            if !needed_providers.contains(&project.provider) {
                needed_providers.push(project.provider);
            }
        }
        let (installed, summaries) = scan_installed(
            context.providers,
            context.install_dir,
            context.kind,
            &prefetch,
            &needed_providers,
        )
        .await?;
        self.summaries.extend(summaries);

        let root = ResolvedContent {
            summary: summary.clone(),
            version: version.summary.clone(),
        };
        upsert_explicit(selected, root);
        let mut queue = VecDeque::from([ResolvedItem { summary, version }]);
        self.resolve_relations(&installed, selected, &mut queue, &optional)
            .await?;
        self.resolve_required(&installed, selected, &mut queue)
            .await
    }

    /// 批量把多个根项目加入已选列表，并递归补齐未安装的 Required 依赖。
    pub async fn add_roots(
        &mut self,
        selected: &mut Vec<ResolvedContent>,
        roots: Vec<(ProjectSummary, ProjectVersion)>,
    ) -> Result<()> {
        let context = self.context;
        let mut queue = VecDeque::new();
        let mut needed_providers = Vec::new();
        for (summary, version) in roots {
            let compatible = version
                .summary
                .is_compatible(context.game_version, context.loader);
            let root = ResolvedContent {
                summary: summary.clone(),
                version: version.summary.clone(),
            };
            upsert_explicit(selected, root);
            if compatible {
                if !needed_providers.contains(&summary.project.provider) {
                    needed_providers.push(summary.project.provider);
                }
                for relation in &version.relations {
                    if relation.kind == RelationKind::Required
                        && !needed_providers.contains(&relation.project.provider)
                    {
                        needed_providers.push(relation.project.provider);
                    }
                }
                queue.push_back(ResolvedItem { summary, version });
            }
        }
        if queue.is_empty() {
            return Ok(());
        }

        let (installed, summaries) = scan_installed(
            context.providers,
            context.install_dir,
            context.kind,
            &[],
            &needed_providers,
        )
        .await?;
        self.summaries.extend(summaries);
        self.resolve_required(&installed, selected, &mut queue)
            .await
    }

    /// 并发解析一批依赖关系：先批量取缺失摘要，再并发解析版本，最后按关系顺序合并。
    async fn resolve_relations(
        &mut self,
        installed: &HashSet<ProjectRef>,
        selected: &mut Vec<ResolvedContent>,
        queue: &mut VecDeque<ResolvedItem>,
        relations: &[Relation],
    ) -> Result<()> {
        if relations.is_empty() {
            return Ok(());
        }

        let mut missing = Vec::new();
        for relation in relations {
            let project = &relation.project;
            if installed.contains(project)
                || self.summaries.contains_key(project)
                || missing.contains(project)
            {
                continue;
            }
            missing.push(project.clone());
        }
        if !missing.is_empty() {
            let fetched = self.context.providers.projects(&missing).await;
            for project in missing {
                let Some(summary) = fetched.get(&project).cloned() else {
                    bail!(
                        "无法获取依赖项目信息：{} ({:?})",
                        project.id,
                        project.provider
                    );
                };
                self.summaries.insert(project, summary);
            }
        }

        let mut keys: Vec<(DependencyKey, Relation)> = Vec::new();
        let mut seen = HashSet::new();
        for relation in relations {
            if installed.contains(&relation.project) {
                continue;
            }
            let key = (relation.project.clone(), relation.version.clone());
            if seen.insert(key.clone()) {
                keys.push((key, relation.clone()));
            }
        }
        if keys.is_empty() {
            return Ok(());
        }

        let mut results: Vec<Option<(ProjectSummary, ProjectVersion)>> = vec![None; keys.len()];
        let mut joins: JoinSet<Result<(usize, ProjectSummary, ProjectVersion)>> = JoinSet::new();
        let provider_ids = self.context.providers.ids();
        for (index, (key, relation)) in keys.iter().enumerate() {
            if let Some(cached) = self.resolved.get(key) {
                results[index] = Some(cached.clone());
                continue;
            }
            if !provider_ids.contains(&key.0.provider) {
                joins.abort_all();
                bail!("未注册内容源：{:?}", key.0.provider);
            }
            let summary = self
                .summaries
                .get(&key.0)
                .cloned()
                .expect("依赖摘要已在上一步补齐");
            let providers = self.context.providers.clone();
            let relation = relation.clone();
            let game_version = self.context.game_version.map(str::to_string);
            let loader = self.context.loader.map(str::to_string);
            let title = summary.name.clone();
            let project_id = key.0.provider.display_name().to_string() + ":" + &key.0.id;
            let permits = Arc::clone(&self.permits);
            joins.spawn(async move {
                let result = async {
                    let _permit = permits
                        .acquire_owned()
                        .await
                        .map_err(|_| anyhow!("依赖解析已取消"))?;
                    let version = resolve_dependency_version(
                        &providers,
                        &relation,
                        game_version.as_deref(),
                        loader.as_deref(),
                    )
                    .await
                    .with_context(|| format!("解析依赖 {title} 的版本失败"))?;
                    Ok::<_, anyhow::Error>((index, summary, version))
                };
                result
                    .await
                    .with_context(|| format!("项目 {project_id} 依赖解析失败"))
            });
        }

        while let Some(joined) = joins.join_next().await {
            match joined {
                Ok(Ok((index, summary, version))) => {
                    results[index] = Some((summary, version));
                }
                Ok(Err(err)) => {
                    joins.abort_all();
                    return Err(err);
                }
                Err(err) if err.is_cancelled() => {
                    joins.abort_all();
                    bail!("依赖解析任务已取消");
                }
                Err(err) => {
                    joins.abort_all();
                    bail!("依赖解析任务崩溃：{err}");
                }
            }
        }

        for (index, (key, _relation)) in keys.into_iter().enumerate() {
            let (summary, version) = results[index].take().expect("依赖结果已填齐");
            self.resolved
                .insert(key, (summary.clone(), version.clone()));
            merge_dependency(selected, queue, summary, version);
        }
        Ok(())
    }

    async fn resolve_required(
        &mut self,
        installed: &HashSet<ProjectRef>,
        selected: &mut Vec<ResolvedContent>,
        queue: &mut VecDeque<ResolvedItem>,
    ) -> Result<()> {
        let mut visited: HashSet<(String, String)> = HashSet::new();
        while !queue.is_empty() {
            let frontier: Vec<ResolvedItem> = queue.drain(..).collect();
            let mut relations = Vec::new();
            for item in frontier {
                let visit_key = (
                    project_key(&item.summary.project, &item.summary.slug),
                    item.version.id.clone(),
                );
                if !visited.insert(visit_key) {
                    continue;
                }
                let current = selected.iter().any(|existing| {
                    existing.version.id == item.version.summary.id
                        && matches(existing, &item.summary.project, &item.summary.slug)
                });
                if !current {
                    continue;
                }
                relations.extend(
                    item.version
                        .relations
                        .iter()
                        .filter(|relation| relation.kind == RelationKind::Required)
                        .cloned(),
                );
            }
            if relations.is_empty() {
                continue;
            }
            self.resolve_relations(installed, selected, queue, &relations)
                .await?;
        }
        Ok(())
    }
}

/// 依赖版本：平台钉住的版本兼容就用它；否则按 Modrinth App 的规则取当前游戏版本与
/// 加载器下的最新兼容版本。
async fn resolve_dependency_version(
    providers: &Providers,
    relation: &Relation,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> Result<ProjectVersion> {
    if let Some(version_id) = relation.version.as_deref()
        && let Ok(version) = providers.version(&relation.project, version_id).await
        && version.summary.is_compatible(game_version, loader)
    {
        return Ok(version);
    }
    let picked = providers
        .latest_version(&relation.project, game_version, loader)
        .await
        .with_context(|| format!("获取项目 {} 的版本列表失败", relation.project.id))?
        .ok_or_else(|| anyhow!("项目 {} 没有兼容的版本", relation.project.id))?;
    providers
        .version(&relation.project, &picked.id)
        .await
        .with_context(|| format!("获取版本 {} 的详细信息失败", picked.id))
}

fn merge_dependency(
    selected: &mut Vec<ResolvedContent>,
    queue: &mut VecDeque<ResolvedItem>,
    summary: ProjectSummary,
    version: ProjectVersion,
) {
    let dep = ResolvedContent {
        summary: summary.clone(),
        version: version.summary.clone(),
    };
    match selected
        .iter()
        .position(|existing| matches(existing, &dep.summary.project, &dep.summary.slug))
    {
        Some(index) => {
            if dep.version.published > selected[index].version.published {
                selected[index] = dep;
                queue.push_back(ResolvedItem { summary, version });
            }
        }
        None => {
            selected.push(dep);
            queue.push_back(ResolvedItem { summary, version });
        }
    }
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
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use anyhow::{Result, anyhow};
    use async_trait::async_trait;
    use time::OffsetDateTime;

    use super::*;
    use crate::model::{
        Channel, ContentType, IdentifiedVersion, LoaderTag, PackageFile, ProviderId,
    };
    use crate::provider::{
        Identifier, Provider, ProviderOptions, SearchPage, SearchQuery, VersionFilter,
    };

    #[derive(Default)]
    struct ApiCounts {
        identify_calls: AtomicUsize,
        project_calls: AtomicUsize,
        project_ids: AtomicUsize,
        versions: Mutex<HashMap<String, usize>>,
        version: Mutex<HashMap<String, usize>>,
    }

    struct FakeProvider {
        projects: HashMap<String, ProjectSummary>,
        versions: HashMap<String, Vec<ProjectVersion>>,
        counts: Arc<ApiCounts>,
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
            self.counts.project_calls.fetch_add(1, Ordering::SeqCst);
            self.counts
                .project_ids
                .fetch_add(ids.len(), Ordering::SeqCst);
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
            *self
                .counts
                .versions
                .lock()
                .unwrap()
                .entry(project.to_string())
                .or_default() += 1;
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
            *self
                .counts
                .version
                .lock()
                .unwrap()
                .entry(project.to_string())
                .or_default() += 1;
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
        async fn identify(&self, paths: &[PathBuf]) -> Result<HashMap<PathBuf, IdentifiedVersion>> {
            self.counts.identify_calls.fetch_add(1, Ordering::SeqCst);
            Ok(paths
                .iter()
                .map(|path| {
                    (
                        path.clone(),
                        IdentifiedVersion {
                            project: ProjectRef::new(ProviderId::Modrinth, "b"),
                            id: "b-installed".to_string(),
                            version: Some("installed".to_string()),
                        },
                    )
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
            version: Some(id.to_string()),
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

    fn fake_providers_counted(
        projects: Vec<ProjectSummary>,
        versions: Vec<ProjectVersion>,
    ) -> (Providers, Arc<ApiCounts>) {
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
        let counts = Arc::new(ApiCounts::default());
        let providers = Providers::from_provider_entries(vec![(
            ProviderId::Modrinth,
            Arc::new(FakeProvider {
                projects: project_map,
                versions: version_map,
                counts: Arc::clone(&counts),
            }),
        )]);
        (providers, counts)
    }

    fn fake_providers(projects: Vec<ProjectSummary>, versions: Vec<ProjectVersion>) -> Providers {
        fake_providers_counted(projects, versions).0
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

    #[allow(clippy::too_many_arguments)]
    async fn add_with_dependencies(
        providers: &Providers,
        kind: ContentType,
        install_dir: &Path,
        game_version: Option<&str>,
        loader: Option<&str>,
        selected: &mut Vec<ResolvedContent>,
        summary: ProjectSummary,
        version: ProjectVersion,
        optional: &[Relation],
        concurrency: usize,
    ) -> Result<()> {
        let mut resolver = Resolver::new(
            ContentContext {
                providers,
                kind,
                install_dir,
                game_version,
                loader,
            },
            concurrency,
        );
        resolver.add(selected, summary, version, optional).await
    }

    async fn add_roots_with_dependencies(
        providers: &Providers,
        game_version: Option<&str>,
        loader: Option<&str>,
        selected: &mut Vec<ResolvedContent>,
        roots: Vec<(ProjectSummary, ProjectVersion)>,
        concurrency: usize,
    ) -> Result<()> {
        let mut resolver = Resolver::new(
            ContentContext {
                providers,
                kind: ContentType::Mod,
                install_dir: Path::new(""),
                game_version,
                loader,
            },
            concurrency,
        );
        resolver.add_roots(selected, roots).await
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
        assert!(v.is_compatible(Some("1.21.1"), Some("fabric")));
        assert!(!v.is_compatible(Some("1.20.1"), Some("fabric")));
        assert!(!v.is_compatible(Some("1.21.1"), Some("forge")));

        let empty = version("p", "2", Channel::Release, day(0), &[], &[]);
        assert!(empty.is_compatible(Some("1.20.1"), Some("forge")));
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
            8,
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
            8,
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
            8,
        )
        .await
        .unwrap();
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().any(|item| item.summary.project.id == "b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn recursion_skips_installed_dependency() {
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
            8,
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
                8,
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
                8,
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
            8,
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
            8,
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

    #[tokio::test]
    async fn latest_compatible_version_falls_back_across_channels() {
        let providers = fake_providers(
            Vec::new(),
            vec![
                dep_version("b", "b-beta", Channel::Beta, day(11), vec![]),
                dep_version("b", "b-alpha", Channel::Alpha, day(12), vec![]),
            ],
        );
        let project = ProjectRef::new(ProviderId::Modrinth, "b");
        let latest = providers
            .latest_version(&project, Some("1.21.1"), Some("fabric"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest.id, "b-beta");

        let beta = fake_providers(
            Vec::new(),
            vec![dep_version("b", "b-alpha", Channel::Alpha, day(12), vec![])],
        );
        let latest = beta
            .latest_version(&project, Some("1.21.1"), Some("fabric"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest.id, "b-alpha");
    }

    #[tokio::test]
    async fn prefetched_summaries_do_not_duplicate_installed_requests() {
        let root_summary = summary("a", "root");
        let installed_summary = summary("b", "installed-slug");
        let dep_summary = summary("c", "prefetched-slug");
        let relation = |project: &str| Relation {
            project: ProjectRef::new(ProviderId::Modrinth, project),
            version: None,
            kind: RelationKind::Required,
        };
        let root_v = dep_version(
            "a",
            "a-v",
            Channel::Release,
            day(1),
            vec![relation("b"), relation("c")],
        );
        let c_v = dep_version("c", "c-v", Channel::Release, day(2), vec![]);
        let counts = Arc::new(ApiCounts::default());
        let mut projects = HashMap::new();
        projects.insert("b".to_string(), installed_summary);
        projects.insert("c".to_string(), dep_summary);
        let mut versions = HashMap::new();
        versions.insert("c".to_string(), vec![c_v]);
        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::Modrinth,
                Arc::new(FakeProvider {
                    projects,
                    versions,
                    counts: Arc::clone(&counts),
                }),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(FakeProvider {
                    projects: HashMap::new(),
                    versions: HashMap::new(),
                    counts: Arc::new(ApiCounts::default()),
                }),
            ),
        ]);
        let dir = temp_install_dir("prefetch");
        std::fs::write(dir.join("mods").join("installed.jar"), b"installed bytes").unwrap();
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
            8,
        )
        .await
        .unwrap();

        let ids: Vec<&str> = selected
            .iter()
            .map(|item| item.summary.project.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(counts.project_calls.load(Ordering::SeqCst), 1);
        assert_eq!(counts.project_ids.load(Ordering::SeqCst), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn installed_scan_only_queries_the_root_provider() {
        let root_summary = summary("a", "root");
        let dep_summary = summary("b", "dep");
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: None,
            kind: RelationKind::Required,
        };
        let root_v = dep_version("a", "a-v", Channel::Release, day(1), vec![relation]);
        let dep_v = dep_version("b", "b-v", Channel::Release, day(2), vec![]);
        let mut projects = HashMap::new();
        projects.insert("a".to_string(), root_summary.clone());
        projects.insert("b".to_string(), dep_summary);
        let mut versions = HashMap::new();
        versions.insert("b".to_string(), vec![dep_v]);
        let modrinth_counts = Arc::new(ApiCounts::default());
        let curseforge_counts = Arc::new(ApiCounts::default());
        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::Modrinth,
                Arc::new(FakeProvider {
                    projects,
                    versions,
                    counts: Arc::clone(&modrinth_counts),
                }),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(FakeProvider {
                    projects: HashMap::new(),
                    versions: HashMap::new(),
                    counts: Arc::clone(&curseforge_counts),
                }),
            ),
        ]);
        let dir = temp_install_dir("root-provider");
        std::fs::write(dir.join("mods").join("installed.jar"), b"installed bytes").unwrap();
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
            8,
        )
        .await
        .unwrap();

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].summary.project.id, "a");
        assert_eq!(modrinth_counts.identify_calls.load(Ordering::SeqCst), 1);
        assert_eq!(curseforge_counts.identify_calls.load(Ordering::SeqCst), 0);
        assert_eq!(curseforge_counts.project_calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn installed_scan_ignores_bundled_and_incompatible_providers() {
        let root_summary = summary("a", "root");
        let dep_summary = summary("b", "dep");
        let relations = vec![
            Relation {
                project: ProjectRef::new(ProviderId::Modrinth, "b"),
                version: None,
                kind: RelationKind::Required,
            },
            Relation {
                project: ProjectRef::new(ProviderId::CurseForge, "7"),
                version: None,
                kind: RelationKind::Bundled,
            },
            Relation {
                project: ProjectRef::new(ProviderId::CurseForge, "8"),
                version: None,
                kind: RelationKind::Incompatible,
            },
        ];
        let root_v = dep_version("a", "a-v", Channel::Release, day(1), relations);
        let dep_v = dep_version("b", "b-v", Channel::Release, day(2), vec![]);
        let mut projects = HashMap::new();
        projects.insert("a".to_string(), root_summary.clone());
        projects.insert("b".to_string(), dep_summary);
        let mut versions = HashMap::new();
        versions.insert("b".to_string(), vec![dep_v]);
        let modrinth_counts = Arc::new(ApiCounts::default());
        let curseforge_counts = Arc::new(ApiCounts::default());
        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::Modrinth,
                Arc::new(FakeProvider {
                    projects,
                    versions,
                    counts: Arc::clone(&modrinth_counts),
                }),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(FakeProvider {
                    projects: HashMap::new(),
                    versions: HashMap::new(),
                    counts: Arc::clone(&curseforge_counts),
                }),
            ),
        ]);
        let dir = temp_install_dir("bundled-provider");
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
            8,
        )
        .await
        .unwrap();

        let ids: Vec<&str> = selected
            .iter()
            .map(|item| item.summary.project.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(curseforge_counts.identify_calls.load(Ordering::SeqCst), 0);
        assert_eq!(curseforge_counts.project_calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn root_without_dependencies_skips_installed_scan() {
        let root_summary = summary("a", "root");
        let root_v = dep_version("a", "a-v", Channel::Release, day(1), vec![]);
        let (providers, counts) =
            fake_providers_counted(vec![root_summary.clone()], vec![root_v.clone()]);
        let dir = temp_install_dir("no-deps");
        std::fs::write(dir.join("mods").join("installed.jar"), b"installed bytes").unwrap();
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
            8,
        )
        .await
        .unwrap();

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].summary.project.id, "a");
        assert_eq!(counts.identify_calls.load(Ordering::SeqCst), 0);
        assert_eq!(counts.project_calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn batch_roots_add_required_dependencies_once() {
        let a_summary = summary("a", "root");
        let b_summary = summary("b", "second");
        let c_summary = summary("c", "dep");
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "c"),
            version: None,
            kind: RelationKind::Required,
        };
        let a_v = dep_version("a", "a-v", Channel::Release, day(1), vec![relation]);
        let b_v = dep_version("b", "b-v", Channel::Release, day(1), vec![]);
        let c_v = dep_version("c", "c-v", Channel::Release, day(1), vec![]);
        let providers = fake_providers(
            vec![a_summary.clone(), b_summary.clone(), c_summary],
            vec![a_v.clone(), b_v.clone(), c_v],
        );
        let dir = temp_install_dir("batch");
        let mut selected = Vec::new();

        add_roots_with_dependencies(
            &providers,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            vec![(a_summary, a_v), (b_summary, b_v)],
            8,
        )
        .await
        .unwrap();

        let ids: Vec<&str> = selected
            .iter()
            .map(|item| item.summary.project.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn superseded_queued_dependency_does_not_expand_its_children() {
        let a_summary = summary("a", "root");
        let b_summary = summary("b", "dep");
        let c_summary = summary("c", "old-child");
        let root_v = dep_version(
            "a",
            "a-v",
            Channel::Release,
            day(1),
            vec![
                Relation {
                    project: ProjectRef::new(ProviderId::Modrinth, "b"),
                    version: Some("b-old".to_string()),
                    kind: RelationKind::Required,
                },
                Relation {
                    project: ProjectRef::new(ProviderId::Modrinth, "b"),
                    version: None,
                    kind: RelationKind::Required,
                },
            ],
        );
        let b_old = dep_version(
            "b",
            "b-old",
            Channel::Release,
            day(2),
            vec![Relation {
                project: ProjectRef::new(ProviderId::Modrinth, "c"),
                version: None,
                kind: RelationKind::Required,
            }],
        );
        let b_new = dep_version("b", "b-new", Channel::Release, day(3), vec![]);
        let c_v = dep_version("c", "c-v", Channel::Release, day(1), vec![]);
        let providers = fake_providers(
            vec![a_summary.clone(), b_summary, c_summary],
            vec![root_v.clone(), b_old, b_new, c_v],
        );
        let dir = temp_install_dir("superseded");
        let mut selected = Vec::new();

        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            a_summary,
            root_v,
            &[],
            8,
        )
        .await
        .unwrap();

        let ids: Vec<&str> = selected
            .iter()
            .map(|item| item.summary.project.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b"]);
        let b = selected
            .iter()
            .find(|item| item.summary.project.id == "b")
            .unwrap();
        assert_eq!(b.version.id, "b-new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_dependency_is_batched_and_resolved_once() {
        let a_summary = summary("a", "root-a");
        let b_summary = summary("b", "root-b");
        let c_summary = summary("c", "dep");
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "c"),
            version: None,
            kind: RelationKind::Required,
        };
        let a_v = dep_version("a", "a-v", Channel::Release, day(1), vec![relation.clone()]);
        let b_v = dep_version("b", "b-v", Channel::Release, day(1), vec![relation]);
        let c_v = dep_version("c", "c-v", Channel::Release, day(1), vec![]);
        let (providers, counts) = fake_providers_counted(
            vec![a_summary.clone(), b_summary.clone(), c_summary],
            vec![a_v.clone(), b_v.clone(), c_v],
        );
        let dir = temp_install_dir("shared");
        let mut selected = Vec::new();

        add_roots_with_dependencies(
            &providers,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            vec![(a_summary, a_v), (b_summary, b_v)],
            8,
        )
        .await
        .unwrap();

        let ids: Vec<&str> = selected
            .iter()
            .map(|item| item.summary.project.id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
        assert_eq!(counts.project_calls.load(Ordering::SeqCst), 1);
        assert_eq!(counts.project_ids.load(Ordering::SeqCst), 1);
        assert_eq!(
            counts.versions.lock().unwrap().get("c"),
            Some(&1),
            "共享依赖的版本列表只应查询一次"
        );
        assert_eq!(
            counts.version.lock().unwrap().get("c"),
            Some(&1),
            "共享依赖的完整版本只应查询一次"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
