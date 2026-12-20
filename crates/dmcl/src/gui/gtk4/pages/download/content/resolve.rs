//! 待下载项、下载任务构造与版本推荐、版本排序。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use dmcl_content::{
    Channel, ContentContext, ContentType, ProjectSummary, ProjectVersion, ProviderId, Providers,
    Relation, ResolvedContent, Resolver, VersionSummary, invalidate_content_paths,
};
use dmcl_download::{Checksum, DownloadItem};
use dmcl_game::{GameFilesOptions, InstanceLock, VersionRef, lock_instance_task};
use dmcl_task::{TaskGraph, TaskGraphBuilder, task_fn};

/// 把待下载项转成下载层条目；目标文件必须落在 `install_dir` 下。
pub(crate) fn download_items(
    items: &[ResolvedContent],
    install_dir: &Path,
    source: &dmcl_mirror::Source,
    curseforge_api_key: Option<&str>,
) -> Result<Vec<DownloadItem>> {
    let mut out = Vec::with_capacity(items.len());
    let mut paths = HashSet::new();
    for item in items {
        let file = item
            .version
            .primary_file()
            .ok_or_else(|| anyhow!("{} 没有可下载的文件", item.summary.name))?;
        let name = safe_file_name(&file.filename)
            .with_context(|| format!("{} 的文件名不合法", item.summary.name))?;
        let save_to = install_dir.join(name);
        if !paths.insert(path_key(&save_to)) {
            bail!(
                "待下载列表里有多个文件会保存到同一路径：{}",
                save_to.display()
            );
        }
        out.push(download_item(item, save_to, source, curseforge_api_key)?);
    }
    Ok(out)
}

/// 把单个待下载项转成下载层条目，目标路径由调用方决定。
pub(crate) fn download_item(
    item: &ResolvedContent,
    save_to: PathBuf,
    source: &dmcl_mirror::Source,
    curseforge_api_key: Option<&str>,
) -> Result<DownloadItem> {
    let file = item
        .version
        .primary_file()
        .ok_or_else(|| anyhow!("{} 没有可下载的文件", item.summary.name))?;
    let url = file
        .url
        .as_deref()
        .ok_or_else(|| anyhow!("{} 的文件没有可用下载地址", item.summary.name))?;
    let checksum = file
        .sha512
        .as_deref()
        .map(Checksum::sha512)
        .or_else(|| file.sha1.as_deref().map(Checksum::sha1));
    let size = (file.size > 0).then_some(file.size);
    let mut download = DownloadItem::from_source(url, save_to, source)
        .with_checksum(checksum)
        .with_size(size)
        .named(format!(
            "{} {}",
            item.summary.name,
            item.version
                .version
                .as_deref()
                .filter(|version| !version.trim().is_empty())
                .unwrap_or(&item.version.display_name)
        ));
    if item.summary.project.provider == ProviderId::CurseForge
        && let Some(api_key) = curseforge_api_key
    {
        download = download.with_header("x-api-key", api_key)?;
    }
    Ok(download)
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

/// 下载任务离开作用域时失效全部目标路径，覆盖成功、失败与取消。
struct InvalidatePaths(Vec<PathBuf>);

impl InvalidatePaths {
    fn from_items(items: &[DownloadItem]) -> Self {
        Self(items.iter().map(|item| item.save_to.clone()).collect())
    }
}

impl Drop for InvalidatePaths {
    fn drop(&mut self) {
        invalidate_content_paths(&self.0);
    }
}

async fn wait_downloads(
    handles: Vec<dmcl_task::DynamicHandle<()>>,
    _paths: InvalidatePaths,
) -> Result<()> {
    let mut failure = None;
    for handle in handles {
        if let Err(err) = handle.wait().await {
            failure.get_or_insert(err);
        }
    }
    if let Some(err) = failure {
        return Err(err);
    }
    Ok(())
}

fn lock_instance_step(
    builder: &mut TaskGraphBuilder,
    reference: VersionRef,
) -> dmcl_task::Handle<InstanceLock> {
    let step = builder.step("锁定实例");
    builder.add(step, "锁定实例", (), lock_instance_task(reference))
}

/// 构造内容下载任务图。
pub(crate) fn download_task(
    game: GameFilesOptions,
    items: Vec<DownloadItem>,
    reference: VersionRef,
    name: String,
) -> Result<TaskGraph<()>> {
    let mut builder = TaskGraphBuilder::new(name);
    let lock = lock_instance_step(&mut builder, reference);
    let step = builder.step("下载内容");
    let downloads = game.download_context(builder.progress());
    let done = builder.add(
        step,
        "下载内容文件",
        lock,
        task_fn(move |lock: Arc<InstanceLock>, ctx| {
            let downloads = downloads.clone();
            let items = items.clone();
            async move {
                let _lock = lock;
                let paths = InvalidatePaths::from_items(&items);
                let handles = downloads.prepare(&ctx, ctx.step(), items).await?;
                wait_downloads(handles, paths).await
            }
        }),
    );
    builder
        .build(done)
        .map_err(|err| anyhow!("构造下载任务失败：{err}"))
}

/// 无须确认模式直接把依赖解析接进下载任务所需的信息。
pub(crate) struct ResolveDownloadInit {
    pub providers: Arc<Providers>,
    pub kind: ContentType,
    pub install_dir: PathBuf,
    pub reference: VersionRef,
    pub game_version: Option<String>,
    pub loader: Option<String>,
    pub summary: ProjectSummary,
    pub version: ProjectVersion,
    pub optional: Vec<Relation>,
    pub concurrency: usize,
    pub source: dmcl_mirror::Source,
    pub curseforge_api_key: Option<String>,
    pub game: GameFilesOptions,
    pub name: String,
}

struct ResolvedDownload {
    selected: Vec<ResolvedContent>,
    _lock: Arc<InstanceLock>,
}

/// 构造包含依赖解析与文件下载的完整任务图。
pub(crate) fn resolve_download_task(init: ResolveDownloadInit) -> Result<TaskGraph<()>> {
    let ResolveDownloadInit {
        providers,
        kind,
        install_dir,
        reference,
        game_version,
        loader,
        summary,
        version,
        optional,
        concurrency,
        source,
        curseforge_api_key,
        game,
        name,
    } = init;
    let mut builder = TaskGraphBuilder::new(name);
    let lock = lock_instance_step(&mut builder, reference);
    let resolve_step = builder.step("解析依赖");
    let download_step = builder.step("下载内容");
    let resolve_install_dir = install_dir.clone();
    let resolved = builder.add(
        resolve_step,
        "解析依赖",
        lock,
        task_fn(move |lock: Arc<InstanceLock>, ctx| {
            let install_dir = resolve_install_dir.clone();
            let providers = Arc::clone(&providers);
            let game_version = game_version.clone();
            let loader = loader.clone();
            let summary = summary.clone();
            let version = version.clone();
            let optional = optional.clone();
            async move {
                ctx.check_cancelled()?;
                let mut selected = Vec::new();
                let context = ContentContext {
                    providers: &providers,
                    kind,
                    install_dir: &install_dir,
                    game_version: game_version.as_deref(),
                    loader: loader.as_deref(),
                };
                Resolver::new(context, concurrency)
                    .add(&mut selected, summary, version, &optional)
                    .await?;
                ctx.check_cancelled()?;
                Ok(ResolvedDownload {
                    selected,
                    _lock: lock,
                })
            }
        }),
    );
    let downloads = game.download_context(builder.progress());
    let done = builder.add(
        download_step,
        "下载内容文件",
        resolved,
        task_fn(move |resolved: Arc<ResolvedDownload>, ctx| {
            let downloads = downloads.clone();
            let install_dir = install_dir.clone();
            let source = source.clone();
            let curseforge_api_key = curseforge_api_key.clone();
            async move {
                let _lock = Arc::clone(&resolved._lock);
                let items = download_items(
                    resolved.selected.as_slice(),
                    &install_dir,
                    &source,
                    curseforge_api_key.as_deref(),
                )?;
                let paths = InvalidatePaths::from_items(&items);
                let handles = downloads.prepare(&ctx, ctx.step(), items).await?;
                wait_downloads(handles, paths).await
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
    if let Some(preferred) = preferred
        && let Some(index) = versions.iter().position(|version| version == preferred)
    {
        let version = versions.remove(index);
        versions.insert(0, version);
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
        .filter(|version| version.is_compatible(game_version, loader))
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
    use dmcl_content::ProjectRef;
    use dmcl_content::{ContentType, LoaderTag, PackageFile, ProjectSummary, ProviderId};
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
        let item = |filename: &str, url: Option<&str>| ResolvedContent {
            summary: summary("p", "project"),
            version: VersionSummary {
                project: ProjectRef::new(ProviderId::Modrinth, "p"),
                id: "v".to_string(),
                version: Some("1.0".to_string()),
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
            None,
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].save_to, dir.join("a.jar"));
        assert!(items[0].checksum.is_some());
        assert!(items[0].headers.is_empty());

        let mut curseforge = item("cf.jar", Some("https://edge.forgecdn.net/files/1/2/cf.jar"));
        curseforge.summary.project = ProjectRef::new(ProviderId::CurseForge, "7");
        curseforge.version.project = curseforge.summary.project.clone();
        let items = download_items(&[curseforge], &dir, &source, Some("secret-key")).unwrap();
        assert_eq!(items[0].headers.get("x-api-key").unwrap(), "secret-key");

        assert!(
            download_items(
                &[item("../a.jar", Some("https://e/a"))],
                &dir,
                &source,
                None
            )
            .is_err()
        );
        assert!(download_items(&[item("a.jar", None)], &dir, &source, None).is_err());
        assert!(
            download_items(
                &[
                    item("a.jar", Some("https://e/a")),
                    item("a.jar", Some("https://e/b")),
                ],
                &dir,
                &source,
                None,
            )
            .is_err()
        );
    }
}
