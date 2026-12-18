//! 内容下载的依赖解析、待下载列表项与下载任务构造。

use std::collections::{HashSet, VecDeque};
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use dmcl_content::provider::Provider;
use dmcl_content::{
    contents, Channel, ContentType, PackageFile, ProjectRef, ProjectSummary, ProjectVersion,
    Providers, Relation, RelationKind, VersionFilter, VersionSummary,
};
use dmcl_download::{Checksum, DownloadItem};
use dmcl_game::GameFilesOptions;
use dmcl_task::{task_fn, TaskGraph, TaskGraphBuilder};

/// 待下载列表中的一项：已选定的项目和版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingItem {
    pub summary: ProjectSummary,
    pub version: VersionSummary,
}

/// 依赖解析队列中的完整版本。
struct ResolvedItem {
    summary: ProjectSummary,
    version: ProjectVersion,
}

impl PendingItem {
    fn matches(&self, project: &ProjectRef, slug: &str) -> bool {
        &self.summary.project == project
            || (!slug.is_empty() && !self.summary.slug.is_empty() && self.summary.slug == slug)
    }

    pub(crate) fn file(&self) -> Option<&PackageFile> {
        self.version.primary_file()
    }
}

/// 一个版本是否兼容当前检索的游戏版本与加载器。
pub(crate) fn is_compatible(
    version: &VersionSummary,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> bool {
    if let Some(wanted) = game_version {
        if !version.game_versions.is_empty()
            && !version.game_versions.iter().any(|value| value == wanted)
        {
            return false;
        }
    }
    if let Some(wanted) = loader {
        if !version.loaders.is_empty()
            && !version
                .loaders
                .iter()
                .any(|loader| loader.id.eq_ignore_ascii_case(wanted))
        {
            return false;
        }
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

/// 把用户手动选择的版本加入待下载列表，并递归补齐未安装的 Required 依赖。
///
/// 依赖已装在本地（同平台项目 id 或跨平台 slug）时跳过；已经待下载时按发布时间取更新的
/// 版本。返回更新后的待下载列表。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn add_with_dependencies(
    providers: &Providers,
    kind: ContentType,
    install_dir: &Path,
    game_version: Option<&str>,
    loader: Option<&str>,
    pending: &mut Vec<PendingItem>,
    summary: ProjectSummary,
    version: ProjectVersion,
    optional_relations: &[Relation],
) -> Result<()> {
    let installed = load_installed(install_dir, kind, providers).await?;

    let root = PendingItem {
        summary: summary.clone(),
        version: version.summary.clone(),
    };
    upsert_explicit(pending, root);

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
            pending,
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
                pending,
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
    pending: &mut Vec<PendingItem>,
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

    let dep = PendingItem {
        summary: dep_summary.clone(),
        version: dep_version.summary.clone(),
    };
    match pending
        .iter()
        .position(|existing| existing.matches(&dep.summary.project, &dep.summary.slug))
    {
        Some(index) => {
            if dep.version.published > pending[index].version.published {
                pending[index] = dep;
                queue.push_back(ResolvedItem {
                    summary: dep_summary,
                    version: dep_version,
                });
            }
        }
        None => {
            pending.push(dep);
            queue.push_back(ResolvedItem {
                summary: dep_summary,
                version: dep_version,
            });
        }
    }
    Ok(())
}

/// 用户主动选择的版本：同项目只保留最后一次选择。
fn upsert_explicit(pending: &mut Vec<PendingItem>, item: PendingItem) {
    match pending
        .iter()
        .position(|existing| existing.matches(&item.summary.project, &item.summary.slug))
    {
        Some(index) => pending[index] = item,
        None => pending.push(item),
    }
}

/// 依赖版本：平台钉住的版本兼容就用它，否则选当前游戏版本和加载器下最新兼容版。
async fn resolve_dependency_version(
    provider: &dyn Provider,
    relation: &Relation,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> Result<ProjectVersion> {
    if let Some(version_id) = relation.version.as_deref() {
        if let Ok(version) = provider.version(&relation.project.id, version_id).await {
            if is_compatible(&version.summary, game_version, loader) {
                return Ok(version);
            }
        }
    }
    let filter = VersionFilter {
        game_version: game_version.map(str::to_string),
        loader: loader.map(str::to_string),
        channel: None,
        limit: 1,
    };
    let listed = provider
        .versions(&relation.project.id, &filter)
        .await
        .with_context(|| format!("获取项目 {} 的版本列表失败", relation.project.id))?;
    let picked = listed
        .first()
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

/// 把待下载项转成下载层条目；目标文件必须落在 `install_dir` 下。
pub(crate) fn download_items(
    items: &[PendingItem],
    install_dir: &Path,
    source: &dmcl_mirror::Source,
) -> Result<Vec<DownloadItem>> {
    let mut out = Vec::with_capacity(items.len());
    let mut paths = HashSet::new();
    for item in items {
        let file = item
            .file()
            .ok_or_else(|| anyhow!("{} 没有可下载的文件", item.summary.name))?;
        let url = file
            .url
            .as_deref()
            .ok_or_else(|| anyhow!("{} 的文件没有可用下载地址", item.summary.name))?;
        let name = safe_file_name(&file.filename)
            .with_context(|| format!("{} 的文件名不合法", item.summary.name))?;
        let save_to = install_dir.join(name);
        if !paths.insert(save_to.clone()) {
            bail!(
                "待下载列表里有多个文件会保存到同一路径：{}",
                save_to.display()
            );
        }
        let checksum = file
            .sha512
            .as_deref()
            .map(Checksum::sha512)
            .or_else(|| file.sha1.as_deref().map(Checksum::sha1));
        let size = (file.size > 0).then_some(file.size);
        let download = DownloadItem::from_source(url, save_to, source)
            .with_checksum(checksum)
            .with_size(size)
            .named(format!("{} {}", item.summary.name, item.version.version));
        out.push(download);
    }
    Ok(out)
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

/// 构造内容下载任务图。
pub(crate) fn download_task(
    game: GameFilesOptions,
    items: Vec<DownloadItem>,
    name: String,
) -> Result<TaskGraph<()>> {
    let mut builder = TaskGraphBuilder::new(name);
    let step = builder.step("下载内容");
    let downloads = game.download_context(builder.progress());
    let done = builder.add(
        step,
        "下载内容文件",
        (),
        task_fn(move |_unit: (), ctx| {
            let downloads = downloads.clone();
            let items = items.clone();
            async move {
                let handles = downloads.prepare(&ctx, ctx.step(), items).await?;
                for handle in handles {
                    handle.wait().await?;
                }
                Ok(())
            }
        }),
    );
    builder
        .build(done)
        .map_err(|err| anyhow!("构造下载任务失败：{err}"))
}

/// 支持的 Minecraft 版本排序：当前游戏版本置顶，其余按版本号自然倒序。
pub(crate) fn sort_game_versions(
    mut versions: Vec<String>,
    preferred: Option<&str>,
) -> Vec<String> {
    versions.sort_by(|left, right| compare_mc_versions(right, left).then_with(|| left.cmp(right)));
    if let Some(preferred) = preferred {
        if let Some(index) = versions.iter().position(|version| version == preferred) {
            let version = versions.remove(index);
            versions.insert(0, version);
        }
    }
    versions
}

fn compare_mc_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left = left;
    let mut right = right;
    while !left.is_empty() || !right.is_empty() {
        let (left_is_num, left_chunk) = next_mc_chunk(left);
        let (right_is_num, right_chunk) = next_mc_chunk(right);
        let ordering = if left_chunk.is_empty() {
            if right_chunk.is_empty() {
                std::cmp::Ordering::Equal
            } else {
                std::cmp::Ordering::Less
            }
        } else if right_chunk.is_empty() {
            std::cmp::Ordering::Greater
        } else if left_is_num && right_is_num {
            let left_digits = left_chunk.trim_start_matches('0');
            let right_digits = right_chunk.trim_start_matches('0');
            left_digits
                .len()
                .cmp(&right_digits.len())
                .then_with(|| left_digits.cmp(right_digits))
        } else if left_is_num != right_is_num {
            left_is_num.cmp(&right_is_num)
        } else {
            left_chunk.cmp(right_chunk)
        };
        if ordering != std::cmp::Ordering::Equal {
            return ordering;
        }
        left = &left[left_chunk.len()..];
        right = &right[right_chunk.len()..];
    }
    std::cmp::Ordering::Equal
}

fn next_mc_chunk(value: &str) -> (bool, &str) {
    let Some(first) = value.chars().next() else {
        return (true, "");
    };
    let is_num = first.is_ascii_digit();
    let end = value
        .char_indices()
        .find(|(_, ch)| ch.is_ascii_digit() != is_num)
        .map(|(index, _)| index)
        .unwrap_or(value.len());
    (is_num, &value[..end])
}

/// 推荐下载项：从稳定到不稳定逐级看最新版，只有确实比上一档更新才插到前面，
/// 因此结果天然按发布时间从新到旧排列，不按渠道稳定性排。
pub(crate) fn recommend<'a>(
    versions: &'a [VersionSummary],
    game_version: Option<&str>,
    loader: Option<&str>,
) -> Vec<&'a VersionSummary> {
    let compatible: Vec<&VersionSummary> = versions
        .iter()
        .filter(|version| is_compatible(version, game_version, loader))
        .collect();
    let latest = |channel: Channel| {
        compatible
            .iter()
            .copied()
            .filter(|version| version.channel == channel)
            .max_by_key(|version| version.published)
    };
    let mut out = Vec::new();
    let mut last_published = None;
    for channel in [Channel::Release, Channel::Beta, Channel::Alpha] {
        let Some(version) = latest(channel) else {
            continue;
        };
        if last_published.is_none_or(|previous| version.published > previous) {
            out.insert(0, version);
            last_published = Some(version.published);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_content::model::ProjectRef;
    use dmcl_content::{LoaderTag, ProviderId};
    use time::OffsetDateTime;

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

    fn version(
        id: &str,
        channel: Channel,
        published: OffsetDateTime,
        game_versions: &[&str],
        loaders: &[&str],
    ) -> VersionSummary {
        VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "project"),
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

    #[test]
    fn explicit_selection_replaces_the_same_project_across_providers_by_slug() {
        let mut pending = Vec::new();
        let first = PendingItem {
            summary: summary("a", "sodium"),
            version: version(
                "old",
                Channel::Release,
                OffsetDateTime::UNIX_EPOCH,
                &[],
                &[],
            ),
        };
        upsert_explicit(&mut pending, first);

        let replacement = PendingItem {
            summary: ProjectSummary {
                project: ProjectRef::new(ProviderId::CurseForge, "7"),
                ..summary("a", "sodium")
            },
            version: version(
                "new",
                Channel::Release,
                OffsetDateTime::UNIX_EPOCH,
                &[],
                &[],
            ),
        };
        upsert_explicit(&mut pending, replacement);

        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].summary.project.id, "7");
        assert_eq!(pending[0].version.id, "new");
    }

    #[test]
    fn compatibility_treats_empty_lists_as_unrestricted() {
        let v = version(
            "1",
            Channel::Release,
            OffsetDateTime::UNIX_EPOCH,
            &["1.21.1"],
            &["fabric"],
        );
        assert!(is_compatible(&v, Some("1.21.1"), Some("fabric")));
        assert!(!is_compatible(&v, Some("1.20.1"), Some("fabric")));
        assert!(!is_compatible(&v, Some("1.21.1"), Some("forge")));

        let empty = version("2", Channel::Release, OffsetDateTime::UNIX_EPOCH, &[], &[]);
        assert!(is_compatible(&empty, Some("1.20.1"), Some("forge")));
    }

    #[test]
    fn recommendations_follow_channel_stability_and_newer_prereleases() {
        let t = |day: i64| OffsetDateTime::from_unix_timestamp(day * 86_400).unwrap();
        let versions = vec![
            version("release", Channel::Release, t(10), &["1.21.1"], &["fabric"]),
            version("beta", Channel::Beta, t(11), &["1.21.1"], &["fabric"]),
            version("old-beta", Channel::Beta, t(9), &["1.21.1"], &["fabric"]),
            version("alpha", Channel::Alpha, t(12), &["1.21.1"], &["fabric"]),
            version(
                "old-release",
                Channel::Release,
                t(8),
                &["1.21.1"],
                &["fabric"],
            ),
            version(
                "wrong-version",
                Channel::Release,
                t(20),
                &["1.20.1"],
                &["fabric"],
            ),
        ];

        let picked = recommend(&versions, Some("1.21.1"), Some("fabric"));
        let ids: Vec<_> = picked.iter().map(|version| version.id.as_str()).collect();
        assert_eq!(ids, ["alpha", "beta", "release"]);

        // alpha 不比 beta 新时只保留 release + beta。
        let versions = vec![
            version("release", Channel::Release, t(10), &["1.21.1"], &["fabric"]),
            version("beta", Channel::Beta, t(12), &["1.21.1"], &["fabric"]),
            version("alpha", Channel::Alpha, t(11), &["1.21.1"], &["fabric"]),
        ];
        let picked = recommend(&versions, Some("1.21.1"), Some("fabric"));
        let ids: Vec<_> = picked.iter().map(|version| version.id.as_str()).collect();
        assert_eq!(ids, ["beta", "release"]);

        // 没有兼容版本时不推荐。
        assert!(recommend(&versions, Some("1.12.2"), Some("fabric")).is_empty());
    }

    #[test]
    fn game_versions_put_current_first_then_newest_naturally() {
        let versions = ["1.9", "1.12.2", "1.21.1", "1.20.1", "26.4.1"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let ordered = sort_game_versions(versions, Some("1.12.2"));
        assert_eq!(ordered, ["1.12.2", "26.4.1", "1.21.1", "1.20.1", "1.9"]);
    }

    #[test]
    fn download_items_reject_traversal_and_duplicates() {
        let source = dmcl_mirror::Source::new(
            dmcl_mirror::FetchOptions::default(),
            dmcl_mirror::MirrorSet::new(Vec::new()),
            dmcl_mirror::MirrorPolicy::OfficialFirst,
        );
        let item = |filename: &str, url: Option<&str>| PendingItem {
            summary: summary("p", "project"),
            version: VersionSummary {
                project: ProjectRef::new(ProviderId::Modrinth, "p"),
                id: "v".to_string(),
                version: "1.0".to_string(),
                display_name: "Example 1.0".to_string(),
                channel: Channel::Release,
                published: OffsetDateTime::UNIX_EPOCH,
                game_versions: Vec::new(),
                loaders: Vec::new(),
                files: vec![PackageFile {
                    filename: filename.to_string(),
                    url: url.map(str::to_string),
                    primary: true,
                    size: 10,
                    sha1: Some("aa".to_string()),
                    sha512: None,
                }],
            },
        };
        let dir = std::env::temp_dir().join("content-download-test");
        let items = download_items(
            &[item("a.jar", Some("https://example.com/a.jar"))],
            &dir,
            &source,
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].save_to, dir.join("a.jar"));
        assert!(items[0].checksum.is_some());

        assert!(download_items(&[item("../a.jar", Some("https://e/a"))], &dir, &source).is_err());
        assert!(download_items(&[item("a.jar", None)], &dir, &source).is_err());
        assert!(download_items(
            &[
                item("a.jar", Some("https://e/a")),
                item("a.jar", Some("https://e/b")),
            ],
            &dir,
            &source,
        )
        .is_err());
    }
    struct FakeProvider {
        projects: std::collections::HashMap<String, ProjectSummary>,
        versions: std::collections::HashMap<String, Vec<ProjectVersion>>,
    }

    #[async_trait::async_trait]
    impl Provider for FakeProvider {
        async fn search(
            &self,
            _query: &dmcl_content::SearchQuery,
        ) -> Result<dmcl_content::SearchPage> {
            Ok(dmcl_content::SearchPage {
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
                        .flat_map(|v| v.game_versions.iter().cloned())
                        .collect()
                })
                .unwrap_or_default())
        }

        async fn versions(
            &self,
            project: &str,
            _filter: &VersionFilter,
        ) -> Result<Vec<VersionSummary>> {
            Ok(self
                .versions
                .get(project)
                .map(|versions| {
                    versions
                        .iter()
                        .map(|version| version.summary.clone())
                        .collect()
                })
                .unwrap_or_default())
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

        async fn categories(&self, _kind: ContentType) -> Result<Vec<dmcl_content::Category>> {
            Ok(Vec::new())
        }

        async fn loaders(&self, _kind: ContentType) -> Result<Vec<LoaderTag>> {
            Ok(Vec::new())
        }

        fn hash_kind(&self) -> dmcl_content::HashKind {
            dmcl_content::HashKind::Sha1
        }

        async fn identify(
            &self,
            hashes: &[String],
        ) -> Result<Vec<dmcl_content::provider::HashMatch>> {
            Ok(hashes
                .iter()
                .map(|hash| dmcl_content::provider::HashMatch {
                    hash: hash.clone(),
                    version: dmcl_content::IdentifiedVersion {
                        project: ProjectRef::new(ProviderId::Modrinth, "b"),
                        version: "installed".to_string(),
                    },
                })
                .collect())
        }
    }

    fn temp_install_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dmcl-content-download-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        dir
    }

    fn dep_version(
        id: &str,
        published: OffsetDateTime,
        relations: Vec<Relation>,
    ) -> ProjectVersion {
        VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, id),
            id: format!("{id}-v"),
            version: "1.0".to_string(),
            display_name: format!("{id} 1.0"),
            channel: Channel::Release,
            published,
            game_versions: vec!["1.21.1".to_string()],
            loaders: vec![LoaderTag::new("fabric", "Fabric")],
            files: vec![PackageFile {
                filename: format!("{id}.jar"),
                url: Some(format!("https://example.com/{id}.jar")),
                primary: true,
                size: 1,
                sha1: None,
                sha512: None,
            }],
        }
        .with_relations(relations)
    }

    fn fake_providers(projects: Vec<ProjectSummary>, versions: Vec<ProjectVersion>) -> Providers {
        let mut project_map = std::collections::HashMap::new();
        for project in projects {
            project_map.insert(project.project.id.clone(), project);
        }
        let mut version_map: std::collections::HashMap<String, Vec<ProjectVersion>> =
            std::collections::HashMap::new();
        for version in versions {
            version_map
                .entry(version.project.id.clone())
                .or_default()
                .push(version);
        }
        for list in version_map.values_mut() {
            list.sort_by_key(|version| std::cmp::Reverse(version.published));
        }
        Providers::new(vec![(
            ProviderId::Modrinth,
            std::sync::Arc::new(FakeProvider {
                projects: project_map,
                versions: version_map,
            }),
        )])
    }

    #[tokio::test]
    async fn recursion_updates_pending_with_newer_dependency_version() {
        let t = |day: i64| OffsetDateTime::from_unix_timestamp(day * 86_400).unwrap();
        let mut root_summary = summary("a", "root");
        root_summary.name = "Root".to_string();
        let mut b_summary = summary("b", "dep");
        b_summary.name = "Dep".to_string();
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: None,
            kind: RelationKind::Required,
        };
        let root_v = dep_version("a", t(1), vec![relation]);
        let b_old = dep_version("b", t(2), vec![]);
        let b_new = dep_version("b", t(3), vec![]);
        let providers = fake_providers(
            vec![root_summary.clone(), b_summary.clone()],
            vec![root_v.clone(), b_old.clone(), b_new.clone()],
        );
        let dir = temp_install_dir("newer");
        let mut pending = vec![PendingItem {
            summary: b_summary.clone(),
            version: VersionSummary {
                project: ProjectRef::new(ProviderId::Modrinth, "b"),
                id: "b-v".to_string(),
                version: "0.9".to_string(),
                display_name: "Dep 0.9".to_string(),
                channel: Channel::Release,
                published: t(1),
                game_versions: Vec::new(),
                loaders: Vec::new(),
                files: Vec::new(),
            },
        }];

        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut pending,
            root_summary,
            root_v,
            &[],
        )
        .await
        .unwrap();

        assert_eq!(pending.len(), 2);
        assert!(pending.iter().any(|item| item.summary.project.id == "a"));
        let b = pending
            .iter()
            .find(|item| item.summary.project.id == "b")
            .unwrap();
        assert_eq!(b.version.id, "b-v");
        assert_eq!(b.version.published, t(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn optional_relation_is_added_only_when_selected() {
        let t = |day: i64| OffsetDateTime::from_unix_timestamp(day * 86_400).unwrap();
        let mut root_summary = summary("a", "root");
        root_summary.name = "Root".to_string();
        let mut b_summary = summary("b", "dep");
        b_summary.name = "Dep".to_string();
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: None,
            kind: RelationKind::Optional,
        };
        let root_v = dep_version("a", t(1), vec![relation.clone()]);
        let b_v = dep_version("b", t(2), vec![]);
        let providers = fake_providers(
            vec![root_summary.clone(), b_summary.clone()],
            vec![root_v.clone(), b_v],
        );
        let dir = temp_install_dir("optional");

        let mut pending = Vec::new();
        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut pending,
            root_summary.clone(),
            root_v.clone(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(pending.len(), 1);

        let mut pending = Vec::new();
        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir,
            Some("1.21.1"),
            Some("fabric"),
            &mut pending,
            root_summary,
            root_v,
            &[relation],
        )
        .await
        .unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().any(|item| item.summary.project.id == "b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn recursion_skips_installed_dependency_matched_by_slug() {
        let t = |day: i64| OffsetDateTime::from_unix_timestamp(day * 86_400).unwrap();
        let mut root_summary = summary("a", "root");
        root_summary.name = "Root".to_string();
        let mut b_summary = summary("b", "dep");
        b_summary.name = "Dep".to_string();
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            version: None,
            kind: RelationKind::Required,
        };
        let root_v = dep_version("a", t(1), vec![relation]);
        let b_v = dep_version("b", t(2), vec![]);
        let providers = fake_providers(
            vec![root_summary.clone(), b_summary],
            vec![root_v.clone(), b_v],
        );
        let dir = temp_install_dir("installed");
        std::fs::write(dir.join("mods").join("dep.jar"), b"installed bytes").unwrap();
        let mut pending = Vec::new();

        add_with_dependencies(
            &providers,
            ContentType::Mod,
            &dir.join("mods"),
            Some("1.21.1"),
            Some("fabric"),
            &mut pending,
            root_summary,
            root_v,
            &[],
        )
        .await
        .unwrap();

        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].summary.project.id, "a");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
