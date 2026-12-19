//! 依赖解析：把用户选择的版本加入已选列表，并递归补齐未安装的 Required 依赖。

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::contents::{self, InstalledContent};
use crate::model::{
    ContentType, ProjectRef, ProjectSummary, ProjectVersion, Relation, RelationKind, VersionSummary,
};
use crate::provider::{Provider, Providers};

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
#[derive(Debug, Clone, Default)]
pub struct InstalledIndex {
    projects: HashSet<ProjectRef>,
    slugs: HashSet<String>,
}

impl InstalledIndex {
    /// 用已扫描内容及其项目摘要构造索引，避免升级规划再次扫描和请求摘要。
    pub fn from_scanned(
        installed: &[InstalledContent],
        summaries: &HashMap<ProjectRef, ProjectSummary>,
    ) -> Self {
        let projects = installed
            .iter()
            .flat_map(|item| {
                item.identified
                    .iter()
                    .map(|version| version.project.clone())
            })
            .collect();
        let slugs = summaries
            .values()
            .map(|summary| summary.slug.clone())
            .filter(|slug| !slug.is_empty())
            .collect();
        Self { projects, slugs }
    }

    /// 扫描并识别内容目录，生成已装索引。
    pub async fn scan(
        providers: &Providers,
        install_dir: &Path,
        kind: ContentType,
    ) -> Result<Self> {
        let (installed, _) = scan_installed_index(providers, install_dir, kind, &[]).await?;
        Ok(installed)
    }

    fn contains(&self, project: &ProjectRef, slug: &str) -> bool {
        self.projects.contains(project) || (!slug.is_empty() && self.slugs.contains(slug))
    }
}

async fn scan_installed_contents(
    providers: &Providers,
    install_dir: &Path,
    kind: ContentType,
) -> Result<Vec<InstalledContent>> {
    contents::scan_dir(install_dir, kind, providers)
        .await
        .with_context(|| format!("扫描已安装内容失败：{}", install_dir.display()))
}

async fn scan_installed_index(
    providers: &Providers,
    install_dir: &Path,
    kind: ContentType,
    prefetch: &[ProjectRef],
) -> Result<(InstalledIndex, HashMap<ProjectRef, ProjectSummary>)> {
    let (contents, mut summaries) = tokio::join!(
        scan_installed_contents(providers, install_dir, kind),
        providers.projects(prefetch),
    );
    let contents = contents?;
    // 只有一个内容源时同平台项目 id 已经足够判断已装；跨平台 slug 匹配需要
    // 多平台摘要，单源下不可能命中另一平台的 slug。
    if providers.iter().count() <= 1 {
        let installed = InstalledIndex::from_scanned(&contents, &HashMap::new());
        return Ok((installed, summaries));
    }
    let refs = installed_project_refs(&contents);
    let missing: Vec<ProjectRef> = refs
        .iter()
        .filter(|project| !summaries.contains_key(*project))
        .cloned()
        .collect();
    if !missing.is_empty() {
        summaries.extend(providers.projects(&missing).await);
    }
    // 只把已装项目的摘要交给索引构造，避免预取摘要的 slug 混入已装集合。
    let installed_summaries: HashMap<ProjectRef, ProjectSummary> = refs
        .into_iter()
        .filter_map(|project| {
            let summary = summaries.get(&project)?;
            Some((project, summary.clone()))
        })
        .collect();
    let installed = InstalledIndex::from_scanned(&contents, &installed_summaries);
    Ok((installed, summaries))
}

fn installed_project_refs(installed: &[InstalledContent]) -> Vec<ProjectRef> {
    installed
        .iter()
        .flat_map(|item| {
            item.identified
                .iter()
                .map(|version| version.project.clone())
        })
        .collect()
}

/// 把用户手动选择的版本加入已选列表，并递归补齐未安装的 Required 依赖。
///
/// `installed` 为已有已装内容索引时跳过本地扫描与在线识别，直接复用；为 `None` 时
/// 扫描目录并在返回值里返回新索引，供调用方缓存（不兼容版本提前返回时不扫描）。选择的
/// 版本与给定的游戏版本或加载器不兼容时只加入该版本，不解析依赖。结果写回 `selected`。
#[allow(clippy::too_many_arguments)]
pub async fn add_with_dependencies(
    providers: &Providers,
    kind: ContentType,
    install_dir: &Path,
    installed: Option<&InstalledIndex>,
    game_version: Option<&str>,
    loader: Option<&str>,
    selected: &mut Vec<ResolvedContent>,
    summary: ProjectSummary,
    version: ProjectVersion,
    optional_relations: &[Relation],
    concurrency: usize,
) -> Result<Option<InstalledIndex>> {
    if !is_compatible(&version.summary, game_version, loader) {
        let root = ResolvedContent {
            summary,
            version: version.summary,
        };
        upsert_explicit(selected, root);
        return Ok(None);
    }

    let optional: Vec<Relation> = optional_relations
        .iter()
        .filter(|relation| relation.kind == RelationKind::Optional)
        .cloned()
        .collect();
    // 本地扫描与根版本直接声明的依赖摘要并行请求，少等一个串行网络往返；根依赖与
    // 已装项目的摘要合并后再按缺失补齐，避免对同一项目重复请求。
    let prefetch: Vec<ProjectRef> = version
        .relations
        .iter()
        .filter(|relation| relation.kind == RelationKind::Required)
        .chain(&optional)
        .map(|relation| relation.project.clone())
        .collect();
    match installed {
        Some(installed) => {
            // 已装项目的摘要不会被解析使用（按项目直接跳过），无需再请求。
            let missing: Vec<ProjectRef> = prefetch
                .into_iter()
                .filter(|project| !installed.projects.contains(project))
                .collect();
            let summaries = providers.projects(&missing).await;
            resolve_root_with_dependencies(
                providers,
                installed,
                game_version,
                loader,
                selected,
                summary,
                version,
                &optional,
                DependencyResolver::new(concurrency, summaries),
            )
            .await?;
            Ok(None)
        }
        None => {
            let (installed, summaries) =
                scan_installed_index(providers, install_dir, kind, &prefetch).await?;
            resolve_root_with_dependencies(
                providers,
                &installed,
                game_version,
                loader,
                selected,
                summary,
                version,
                &optional,
                DependencyResolver::new(concurrency, summaries),
            )
            .await?;
            Ok(Some(installed))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn resolve_root_with_dependencies(
    providers: &Providers,
    installed: &InstalledIndex,
    game_version: Option<&str>,
    loader: Option<&str>,
    selected: &mut Vec<ResolvedContent>,
    summary: ProjectSummary,
    version: ProjectVersion,
    optional: &[Relation],
    mut resolver: DependencyResolver,
) -> Result<()> {
    let root = ResolvedContent {
        summary: summary.clone(),
        version: version.summary.clone(),
    };
    upsert_explicit(selected, root);

    let mut queue: VecDeque<ResolvedItem> = VecDeque::from([ResolvedItem { summary, version }]);
    resolver
        .resolve_relations(
            providers,
            installed,
            game_version,
            loader,
            selected,
            &mut queue,
            optional,
        )
        .await?;
    resolve_required(
        providers,
        installed,
        game_version,
        loader,
        selected,
        &mut queue,
        &mut resolver,
    )
    .await
}

/// 批量把多个根项目加入已选列表，并递归补齐未安装的 Required 依赖。
///
/// 与 [`add_with_dependencies`] 语义相同；调用方传入已装内容索引与解析并发上限，
/// 不兼容的根项目只加入自身，不解析依赖。
pub async fn add_roots_with_dependencies(
    providers: &Providers,
    installed: &InstalledIndex,
    game_version: Option<&str>,
    loader: Option<&str>,
    selected: &mut Vec<ResolvedContent>,
    roots: Vec<(ProjectSummary, ProjectVersion)>,
    concurrency: usize,
) -> Result<()> {
    let mut queue = VecDeque::new();
    for (summary, version) in roots {
        let compatible = is_compatible(&version.summary, game_version, loader);
        let root = ResolvedContent {
            summary: summary.clone(),
            version: version.summary.clone(),
        };
        upsert_explicit(selected, root);
        if compatible {
            queue.push_back(ResolvedItem { summary, version });
        }
    }
    if queue.is_empty() {
        return Ok(());
    }
    let mut resolver = DependencyResolver::new(concurrency, HashMap::new());
    resolve_required(
        providers,
        installed,
        game_version,
        loader,
        selected,
        &mut queue,
        &mut resolver,
    )
    .await
}

type DependencyKey = (ProjectRef, Option<String>);

/// 依赖解析的跨层缓存：项目摘要按项目缓存，已解析的（项目、钉住版本）直接复用。
struct DependencyResolver {
    summaries: HashMap<ProjectRef, ProjectSummary>,
    resolved: HashMap<DependencyKey, (ProjectSummary, ProjectVersion)>,
    permits: Arc<Semaphore>,
}

impl DependencyResolver {
    fn new(concurrency: usize, summaries: HashMap<ProjectRef, ProjectSummary>) -> Self {
        Self {
            summaries,
            resolved: HashMap::new(),
            permits: Arc::new(Semaphore::new(concurrency.max(1))),
        }
    }

    /// 并发解析一批依赖关系：先批量取缺失摘要，再并发解析版本，最后按关系顺序合并。
    #[allow(clippy::too_many_arguments)]
    async fn resolve_relations(
        &mut self,
        providers: &Providers,
        installed: &InstalledIndex,
        game_version: Option<&str>,
        loader: Option<&str>,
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
            if installed.projects.contains(project)
                || self.summaries.contains_key(project)
                || missing.contains(project)
            {
                continue;
            }
            missing.push(project.clone());
        }
        if !missing.is_empty() {
            let fetched = providers.projects(&missing).await;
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
            if installed.projects.contains(&relation.project) {
                continue;
            }
            let summary = self
                .summaries
                .get(&relation.project)
                .expect("依赖摘要已在上一步补齐");
            if installed.contains(&relation.project, &summary.slug) {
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
        for (index, (key, relation)) in keys.iter().enumerate() {
            if let Some(cached) = self.resolved.get(key) {
                results[index] = Some(cached.clone());
                continue;
            }
            if providers.get(key.0.provider).is_none() {
                joins.abort_all();
                bail!("未注册内容源：{:?}", key.0.provider);
            }
            let summary = self
                .summaries
                .get(&key.0)
                .cloned()
                .expect("依赖摘要已在上一步补齐");
            let providers = providers.clone();
            let relation = relation.clone();
            let game_version = game_version.map(str::to_string);
            let loader = loader.map(str::to_string);
            let title = summary.name.clone();
            let project_id = key.0.id.clone();
            let permits = Arc::clone(&self.permits);
            joins.spawn(async move {
                let result = async {
                    let _permit = permits
                        .acquire_owned()
                        .await
                        .map_err(|_| anyhow!("依赖解析已取消"))?;
                    let Some(provider) = providers.get(relation.project.provider) else {
                        bail!("未注册内容源：{:?}", relation.project.provider);
                    };
                    let version = resolve_dependency_version(
                        provider,
                        &relation,
                        game_version.as_deref(),
                        loader.as_deref(),
                    )
                    .await
                    .with_context(|| format!("解析依赖 {title} 的版本失败"))?;
                    Ok((index, summary, version))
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
}

async fn resolve_required(
    providers: &Providers,
    installed: &InstalledIndex,
    game_version: Option<&str>,
    loader: Option<&str>,
    selected: &mut Vec<ResolvedContent>,
    queue: &mut VecDeque<ResolvedItem>,
    resolver: &mut DependencyResolver,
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
        resolver
            .resolve_relations(
                providers,
                installed,
                game_version,
                loader,
                selected,
                queue,
                &relations,
            )
            .await?;
    }
    Ok(())
}

/// 当前游戏版本与加载器下的最新兼容版本：先取正式版，没有就回退测试版、内测版。
pub async fn latest_compatible_version(
    provider: &dyn Provider,
    project: &str,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> Result<Option<VersionSummary>> {
    provider
        .latest_version(project, game_version, loader)
        .await
        .with_context(|| format!("获取项目 {project} 的版本列表失败"))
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

/// 依赖版本：平台钉住的版本兼容就用它；否则按 Modrinth App 的规则取当前游戏版本与
/// 加载器下的最新兼容版本。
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
    let picked = latest_compatible_version(provider, &relation.project.id, game_version, loader)
        .await?
        .ok_or_else(|| anyhow!("项目 {} 没有兼容的版本", relation.project.id))?;
    provider
        .version(&relation.project.id, &picked.id)
        .await
        .with_context(|| format!("获取版本 {} 的详细信息失败", picked.id))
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
        Category, Channel, ContentType, HashKind, IdentifiedVersion, LoaderTag, PackageFile,
        ProviderId, SortTag,
    };
    use crate::provider::{HashMatch, Provider, SearchPage, SearchQuery, VersionFilter};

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

        async fn categories(&self, _kind: ContentType) -> Result<Vec<Category>> {
            Ok(Vec::new())
        }

        async fn loaders(&self, _kind: ContentType) -> Result<Vec<LoaderTag>> {
            Ok(Vec::new())
        }

        fn sorts(&self) -> Vec<SortTag> {
            Vec::new()
        }

        fn hash_kind(&self) -> HashKind {
            HashKind::Sha1
        }

        async fn identify(&self, hashes: &[String]) -> Result<Vec<HashMatch>> {
            self.counts.identify_calls.fetch_add(1, Ordering::SeqCst);
            Ok(hashes
                .iter()
                .map(|hash| HashMatch {
                    hash: hash.clone(),
                    version: IdentifiedVersion {
                        project: ProjectRef::new(ProviderId::Modrinth, "b"),
                        id: "b-installed".to_string(),
                        version: Some("installed".to_string()),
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
        let providers = Providers::new(vec![(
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
            None,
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
            None,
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
            None,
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
            None,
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
                None,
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
                None,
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
            None,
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
            None,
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
        let provider = providers.get(ProviderId::Modrinth).unwrap();
        let latest = latest_compatible_version(provider, "b", Some("1.21.1"), Some("fabric"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest.id, "b-beta");

        let beta = fake_providers(
            Vec::new(),
            vec![dep_version("b", "b-alpha", Channel::Alpha, day(12), vec![])],
        );
        let provider = beta.get(ProviderId::Modrinth).unwrap();
        let latest = latest_compatible_version(provider, "b", Some("1.21.1"), Some("fabric"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest.id, "b-alpha");
    }

    #[tokio::test]
    async fn prefetched_summaries_do_not_duplicate_installed_requests_or_leak_slugs() {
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
        let providers = Providers::new(vec![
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
            None,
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
    async fn cached_installed_index_skips_rescan() {
        let root_summary = summary("a", "root");
        let installed_summary = summary("b", "installed");
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: None,
            kind: RelationKind::Required,
        };
        let root_v = dep_version("a", "a-v", Channel::Release, day(1), vec![relation]);
        let installed_v = dep_version("b", "b-installed", Channel::Release, day(1), vec![]);
        let (providers, counts) = fake_providers_counted(
            vec![root_summary.clone(), installed_summary],
            vec![root_v.clone(), installed_v],
        );
        let dir = temp_install_dir("cached-index");
        let mods_dir = dir.join("mods");
        std::fs::write(mods_dir.join("installed.jar"), b"installed bytes").unwrap();

        let mut selected = Vec::new();
        let installed = add_with_dependencies(
            &providers,
            ContentType::Mod,
            &mods_dir,
            None,
            Some("1.21.1"),
            Some("fabric"),
            &mut selected,
            root_summary.clone(),
            root_v.clone(),
            &[],
            8,
        )
        .await
        .unwrap()
        .expect("首次调用应返回扫描得到的已装索引");
        assert_eq!(counts.identify_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            selected
                .iter()
                .map(|item| item.summary.project.id.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );

        let mut selected = Vec::new();
        let scanned = add_with_dependencies(
            &providers,
            ContentType::Mod,
            &mods_dir,
            Some(&installed),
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
        assert!(scanned.is_none());
        assert_eq!(counts.identify_calls.load(Ordering::SeqCst), 1);
        // 缓存命中时已装依赖既不需要重新扫描/识别，也不应再请求摘要或解析版本。
        assert_eq!(counts.project_calls.load(Ordering::SeqCst), 1);
        assert_eq!(counts.project_ids.load(Ordering::SeqCst), 1);
        assert_eq!(
            counts
                .version
                .lock()
                .unwrap()
                .get("b")
                .copied()
                .unwrap_or(0),
            0
        );
        assert_eq!(
            selected
                .iter()
                .map(|item| item.summary.project.id.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );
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

        let installed = InstalledIndex::scan(&providers, &dir.join("mods"), ContentType::Mod)
            .await
            .unwrap();
        add_roots_with_dependencies(
            &providers,
            &installed,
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
            None,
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

        let installed = InstalledIndex::scan(&providers, &dir.join("mods"), ContentType::Mod)
            .await
            .unwrap();
        add_roots_with_dependencies(
            &providers,
            &installed,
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
