//! 由统一执行计划构造下载条目与任务图。

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use dmcl_content::{ApplyPlan, ChangeSession, ContentType, ProviderId, VersionSummary};
use dmcl_download::{Checksum, DownloadItem};
use dmcl_game::{GameFilesOptions, InstanceLock, VersionRef, lock_instance_task};
use dmcl_mirror::Source;
use dmcl_task::{TaskGraph, TaskGraphBuilder, task_fn};

use super::content_kind_label;

/// 下载成功后遗留的清理错误；不影响已完成的下载结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlanTaskOutcome {
    pub(crate) cleanup_error: Option<String>,
}

/// 按实际更改的根派生任务名；没有单一更改根时按实际下载目标数量与内容类型命名。
pub(crate) fn change_task_name(
    session: &ChangeSession,
    plan: &ApplyPlan,
    kind: ContentType,
    verb: &str,
) -> String {
    let changed_roots: Vec<_> = session
        .graph()
        .roots
        .iter()
        .map(|id| session.graph().node(*id))
        .filter(|node| session.action(node).is_some())
        .collect();
    if let [node] = changed_roots.as_slice() {
        let name = session
            .summary_for_version(&node.version)
            .map(|summary| summary.name.as_str())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(node.slug.as_str());
        return format!("{verb} {name}");
    }
    format!(
        "{verb} {} 个{}",
        plan.downloads.len(),
        content_kind_label(kind)
    )
}

/// 把执行计划中的目标节点转成下载层条目。
pub(crate) fn download_items_for_plan(
    session: &ChangeSession,
    plan: &ApplyPlan,
    source: &Source,
    curseforge_api_key: Option<&str>,
) -> Result<Vec<DownloadItem>> {
    let mut out = Vec::with_capacity(plan.downloads.len());
    for (node_id, save_to) in &plan.downloads {
        let node = session.graph().node(*node_id);
        let name = session
            .summary_for_version(&node.version)
            .map(|summary| summary.name.as_str())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(node.slug.as_str());
        out.push(download_item_for_version(
            &node.version.summary,
            name,
            save_to.clone(),
            source,
            curseforge_api_key,
        )?);
    }
    Ok(out)
}

/// 把单个版本转成下载层条目，目标路径由调用方决定。
pub(crate) fn download_item_for_version(
    version: &VersionSummary,
    project_name: &str,
    save_to: PathBuf,
    source: &Source,
    curseforge_api_key: Option<&str>,
) -> Result<DownloadItem> {
    let file = version
        .primary_file()
        .ok_or_else(|| anyhow!("{project_name} 没有可下载的文件"))?;
    let url = file
        .url
        .as_deref()
        .ok_or_else(|| anyhow!("{project_name} 的文件没有可用下载地址"))?;
    let checksum = file
        .sha512
        .as_deref()
        .map(Checksum::sha512)
        .or_else(|| file.sha1.as_deref().map(Checksum::sha1));
    let size = (file.size > 0).then_some(file.size);
    let version_label = version.label(&file.filename);
    let mut download = DownloadItem::from_source(url, save_to, source)
        .with_checksum(checksum)
        .with_size(size)
        .named(format!("{project_name} {version_label}"));
    if version.project.provider == ProviderId::CurseForge
        && let Some(api_key) = curseforge_api_key
    {
        download = download.with_header("x-api-key", api_key)?;
    }
    Ok(download)
}

/// 等待所有下载任务结束；成功替换目标文件时由下载任务更新摘要缓存。
async fn wait_downloads(handles: Vec<dmcl_task::DynamicHandle<()>>) -> Result<()> {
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

async fn remove_paths(paths: &[PathBuf]) -> Result<()> {
    let mut first_error = None;
    for path in paths {
        let metadata = match tokio::fs::symlink_metadata(path).await {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => {
                first_error.get_or_insert_with(|| anyhow!("无法读取 {}：{err}", path.display()));
                continue;
            }
        };
        let result = if metadata.is_dir() {
            tokio::fs::remove_dir_all(path).await
        } else {
            tokio::fs::remove_file(path).await
        };
        if let Err(err) = result {
            first_error.get_or_insert_with(|| anyhow!("无法移除 {}：{err}", path.display()));
        }
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// 构造应用内容更改的任务图：锁定实例 → 下载内容（失败回滚本次新建目标）→ 清理旧文件。
pub(crate) fn download_plan_task(
    game: GameFilesOptions,
    items: Vec<DownloadItem>,
    cleanup: Vec<PathBuf>,
    reference: VersionRef,
    name: String,
) -> Result<TaskGraph<PlanTaskOutcome>> {
    let mut builder = TaskGraphBuilder::new(name);
    let lock = lock_instance_step(&mut builder, reference);
    let download_step = builder.step("下载内容");
    let downloads = game.download_context(builder.progress());
    let done = builder.add(
        download_step,
        "下载内容文件",
        lock,
        task_fn(move |lock: Arc<InstanceLock>, ctx| {
            let downloads = downloads.clone();
            let items = items.clone();
            async move {
                let _lock = lock;
                let new_targets: Vec<PathBuf> = items
                    .iter()
                    .filter(|item| std::fs::symlink_metadata(&item.save_to).is_err())
                    .map(|item| item.save_to.clone())
                    .collect();
                let result = async {
                    let handles = downloads.prepare(&ctx, ctx.step(), items).await?;
                    wait_downloads(handles).await
                }
                .await;
                if let Err(err) = result {
                    if let Err(rollback_err) = remove_paths(&new_targets).await {
                        return Err(anyhow!("{err:#}；回滚本次新建的文件失败：{rollback_err:#}"));
                    }
                    return Err(err);
                }
                Ok(())
            }
        }),
    );
    let cleanup_step = builder.step("清理旧文件");
    let done = builder.add(
        cleanup_step,
        "清理旧内容文件",
        done,
        task_fn(move |_: Arc<()>, _ctx| {
            let cleanup = cleanup.clone();
            async move {
                Ok(PlanTaskOutcome {
                    cleanup_error: remove_paths(&cleanup)
                        .await
                        .err()
                        .map(|err| format!("{err:#}")),
                })
            }
        }),
    );
    builder
        .build(done)
        .map_err(|err| anyhow!("构造下载任务失败：{err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_content::{
        Channel, LoaderTag, PackageFile, ProjectRef, ProjectVersion, VersionSummary,
    };
    use time::OffsetDateTime;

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
    fn download_item_uses_target_path_and_curseforge_header() {
        let source = Source::new(
            dmcl_mirror::FetchOptions::default(),
            dmcl_mirror::MirrorSet::new(Vec::new()),
            dmcl_mirror::MirrorPolicy::OfficialFirst,
        );
        let mut full = ProjectVersion {
            summary: version("v", Channel::Release, OffsetDateTime::UNIX_EPOCH, &[], &[]),
            relations: Vec::new(),
        };
        full.summary.files.push(PackageFile {
            filename: "a.jar".to_string(),
            url: Some("https://example.com/a.jar".to_string()),
            primary: true,
            size: 10,
            sha1: Some("aa".to_string()),
            sha512: None,
        });
        let dir = std::env::temp_dir().join("content-download-test");
        let item =
            download_item_for_version(&full.summary, "Example", dir.join("a.jar"), &source, None)
                .unwrap();
        assert_eq!(item.save_to, dir.join("a.jar"));
        assert!(item.checksum.is_some());
        assert!(item.headers.is_empty());

        let mut curseforge = full.clone();
        curseforge.summary.project = ProjectRef::new(ProviderId::CurseForge, "7");
        let item = download_item_for_version(
            &curseforge.summary,
            "Example",
            dir.join("a.jar"),
            &source,
            Some("secret-key"),
        )
        .unwrap();
        assert_eq!(item.headers.get("x-api-key").unwrap(), "secret-key");
        assert!(
            download_item_for_version(
                &curseforge.summary,
                "Example",
                dir.join("a.jar"),
                &source,
                None
            )
            .is_ok()
        );
    }
}
