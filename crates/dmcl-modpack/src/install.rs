//! 把解析好的整合包模型接入 `dmcl-install` 的安装图。

use std::sync::Arc;

use anyhow::{Context, Result};
use dmcl_download::{Checksum, DownloadItem};
use dmcl_game::{ResolvedVersion, VersionRef};
use dmcl_install::{InstallOptions, InstallOutcome, InstallSpec, install_task_with};
use dmcl_task::{TaskContext, TaskGraph, task_fn};

use crate::archive;
use crate::metadata::{metadata_of, write_metadata};
use crate::model::Modpack;

/// 构造整合包安装任务图：标准安装步骤 + 下载整合包文件 + 写入覆盖层与元数据。
///
/// 整合包文件与覆盖层都在版本目录 `versions/<name>/` 内写入，与标准安装共用实例锁、
/// 下载进度和失败回滚。
pub fn install_modpack_task(
    options: Arc<InstallOptions>,
    spec: InstallSpec,
    pack: Arc<Modpack>,
) -> TaskGraph<InstallOutcome> {
    install_task_with(options, spec, move |graph| {
        let step = graph.step("安装整合包文件");
        let downloads = graph.downloads().clone();
        let download_pack = Arc::clone(&pack);
        let downloaded = graph.add(
            step,
            "下载整合包文件",
            graph.validated().clone(),
            task_fn(move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
                let downloads = downloads.clone();
                let pack = Arc::clone(&download_pack);
                async move {
                    let items = download_items(&version.reference, &pack)?;
                    let handles = downloads.prepare(&ctx, ctx.step(), items).await?;
                    wait_downloads(handles).await?;
                    Ok(version.reference.clone())
                }
            }),
        );
        let write_pack = Arc::clone(&pack);
        graph.add(
            step,
            "写入覆盖层与整合包元数据",
            downloaded,
            task_fn(move |version: Arc<VersionRef>, ctx: TaskContext| {
                let pack = Arc::clone(&write_pack);
                async move {
                    ctx.log(format!("写入整合包覆盖层与元数据：{}", pack.name));
                    let archive_path = pack.overrides.archive.clone();
                    let roots = pack.overrides.roots.clone();
                    let dest = version.dir();
                    let override_dest = dest.clone();
                    let override_files = tokio::task::spawn_blocking(move || {
                        archive::extract_overrides(
                            &archive_path,
                            &roots,
                            &override_dest,
                            None,
                            None,
                        )
                    })
                    .await
                    .context("提取整合包覆盖层任务崩溃")??;
                    if let Some(icon) = &pack.icon {
                        tokio::fs::write(dest.join("logo.png"), icon)
                            .await
                            .context("写入整合包图标失败")?;
                    }
                    let metadata = metadata_of(&pack, override_files);
                    write_metadata(&version.root, &version.name, &metadata).await
                }
            }),
        )
    })
}

pub(crate) async fn wait_downloads(handles: Vec<dmcl_task::DynamicHandle<()>>) -> Result<()> {
    let mut failure = None;
    for handle in handles {
        if let Err(err) = handle.wait().await {
            failure.get_or_insert(err);
        }
    }
    match failure {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

pub(crate) fn download_items(reference: &VersionRef, pack: &Modpack) -> Result<Vec<DownloadItem>> {
    let dir = reference.dir();
    pack.files
        .iter()
        .map(|file| {
            let target = dir.join(&file.path);
            let checksum = file
                .sha512
                .as_deref()
                .map(Checksum::sha512)
                .or_else(|| file.sha1.as_deref().map(Checksum::sha1));
            let mut item = DownloadItem::new(file.urls.clone(), target)
                .with_checksum(checksum)
                .with_size(file.size);
            for (name, value) in &file.headers {
                item = item.with_header(name, value)?;
            }
            Ok(item)
        })
        .collect()
}
