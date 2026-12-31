//! 整合包安装：本地导入模态对话框与在线整合包浏览页。
//!
//! 主页「添加实例」的「导入」选好本地 `.mrpack` / CurseForge zip 后打开
//! [`dialog::ModpackImportDialog`]；「整合包」打开 [`browse::ModpackBrowsePage`]，在浏览页
//! 选中版本后先把整合包下载到临时目录，再打开同一个导入对话框安装。

mod browse;
mod dialog;

pub(crate) use browse::ModpackBrowsePage;
pub(crate) use dialog::{ModpackImportDialog, ModpackImportInit, ModpackImportOut};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow};
use dmcl_content::{Providers, VersionSummary, effective_api_key};
use dmcl_download::DownloadItem;
use dmcl_game::GameFilesOptions;
use dmcl_modpack::{Modpack, resolve_local};
use dmcl_task::{TaskGraph, TaskGraphBuilder, task_fn};
use relm4::gtk;
use relm4::gtk::gio;
use relm4::gtk::prelude::*;

use crate::app::ConfigRef;
use crate::pages::download::content::download_item_for_version;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 在线下载的整合包归档：任务图、临时目录与任务标题。
pub(crate) struct PreparedModpackDownload {
    pub(crate) graph: TaskGraph<PathBuf>,
    pub(crate) dir: PathBuf,
    pub(crate) task_name: String,
}

/// 在线升级准备：下载归档并解析清单的任务图、临时目录与任务标题。
pub(crate) struct PreparedModpackUpgrade {
    pub(crate) graph: TaskGraph<Modpack>,
    pub(crate) dir: PathBuf,
    pub(crate) task_name: String,
}

pub(crate) fn temp_modpack_dir() -> PathBuf {
    let sequence = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("dacite-modpack-{}-{sequence}", std::process::id()))
}

pub(crate) fn safe_modpack_file_name(file_name: &str) -> String {
    let name = Path::new(file_name)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "." && *name != "..");
    match name {
        Some(name) => name.to_string(),
        None => "modpack.mrpack".to_string(),
    }
}

fn download_modpack_task(
    game: GameFilesOptions,
    item: DownloadItem,
    task_name: String,
) -> Result<TaskGraph<PathBuf>> {
    let mut builder = TaskGraphBuilder::new(task_name);
    let step = builder.step("下载整合包");
    let downloads = game.download_context(builder.progress());
    let save_to = item.save_to.clone();
    let done = builder.add(
        step,
        "下载整合包文件",
        (),
        task_fn(move |_: (), ctx| {
            let downloads = downloads.clone();
            let item = item.clone();
            let save_to = save_to.clone();
            async move {
                let handles = downloads.prepare(&ctx, ctx.step(), vec![item]).await?;
                for handle in handles {
                    handle.wait().await?;
                }
                Ok::<PathBuf, anyhow::Error>(save_to)
            }
        }),
    );
    builder
        .build(done)
        .map_err(|err| anyhow!("构造下载任务失败：{err}"))
}

fn prepare_download(
    config: &ConfigRef,
    project_name: &str,
    version: &VersionSummary,
) -> Result<(GameFilesOptions, DownloadItem, PathBuf)> {
    let file = version
        .primary_file()
        .ok_or_else(|| anyhow!("该整合包版本没有可下载的文件"))?;
    let (source, game, curseforge_api_key) = {
        let config = config.read();
        let source = config.download_source();
        let game = config.game_files_options(source.clone());
        let curseforge_api_key =
            effective_api_key(config.download.curseforge_api_key()).map(str::to_owned);
        (source, game, curseforge_api_key)
    };
    let dir = temp_modpack_dir();
    let save_to = dir.join(safe_modpack_file_name(&file.filename));
    let item = match download_item_for_version(
        version,
        project_name,
        save_to,
        &source,
        curseforge_api_key.as_deref(),
    ) {
        Ok(item) => item,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
    };
    Ok((game, item, dir))
}

/// 把指定整合包版本的主文件下载到系统临时目录下的唯一子目录。
pub(crate) fn prepare_modpack_download(
    config: &ConfigRef,
    project_name: &str,
    version: &VersionSummary,
) -> Result<PreparedModpackDownload> {
    let (game, item, dir) = prepare_download(config, project_name, version)?;
    let task_name = format!("下载 {project_name}");
    let graph = match download_modpack_task(game, item, task_name.clone()) {
        Ok(graph) => graph,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
    };
    Ok(PreparedModpackDownload {
        graph,
        dir,
        task_name,
    })
}

/// 把指定整合包版本下载到临时目录并在同一张任务图里解析清单。
pub(crate) fn prepare_modpack_upgrade(
    config: &ConfigRef,
    project_name: &str,
    version: &VersionSummary,
    providers: Providers,
) -> Result<PreparedModpackUpgrade> {
    let (game, item, dir) = prepare_download(config, project_name, version)?;
    let task_name = format!("准备升级 {project_name}");
    let graph = match upgrade_prepare_task(game, item, providers, task_name.clone()) {
        Ok(graph) => graph,
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
    };
    Ok(PreparedModpackUpgrade {
        graph,
        dir,
        task_name,
    })
}

fn upgrade_prepare_task(
    game: GameFilesOptions,
    item: DownloadItem,
    providers: Providers,
    task_name: String,
) -> Result<TaskGraph<Modpack>> {
    let mut builder = TaskGraphBuilder::new(task_name);
    let download_step = builder.step("下载整合包");
    let downloads = game.download_context(builder.progress());
    let save_to = item.save_to.clone();
    let downloaded = builder.add(
        download_step,
        "下载整合包文件",
        (),
        task_fn(move |_: (), ctx| {
            let downloads = downloads.clone();
            let item = item.clone();
            let save_to = save_to.clone();
            async move {
                let handles = downloads
                    .prepare(&ctx, ctx.step(), vec![item])
                    .await
                    .context("下载整合包失败")?;
                for handle in handles {
                    handle.wait().await.context("下载整合包失败")?;
                }
                Ok::<PathBuf, anyhow::Error>(save_to)
            }
        }),
    );
    let resolve_step = builder.step("解析清单");
    let done = builder.add(
        resolve_step,
        "解析整合包清单",
        downloaded,
        task_fn(move |path: Arc<PathBuf>, _ctx| {
            let providers = providers.clone();
            async move {
                let path = (*path).clone();
                resolve_local(&path, &providers)
                    .await
                    .context("解析整合包失败")
            }
        }),
    );
    builder
        .build(done)
        .map_err(|err| anyhow!("构造升级准备任务失败：{err}"))
}

/// 单独解析本地整合包文件的清单。
pub(crate) fn parse_modpack_task(
    path: PathBuf,
    providers: Providers,
    task_name: String,
) -> Result<TaskGraph<Modpack>> {
    let mut builder = TaskGraphBuilder::new(task_name);
    let step = builder.step("解析清单");
    let done = builder.add(
        step,
        "解析整合包清单",
        (),
        task_fn(move |_: (), _ctx| {
            let providers = providers.clone();
            let path = path.clone();
            async move {
                resolve_local(&path, &providers)
                    .await
                    .context("解析整合包失败")
            }
        }),
    );
    builder
        .build(done)
        .map_err(|err| anyhow!("构造解析任务失败：{err}"))
}

pub(crate) fn choose_modpack_file(on_pick: impl FnOnce(std::path::PathBuf) + 'static) {
    let Some(parent) = relm4::main_adw_application().active_window() else {
        return;
    };
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("整合包文件 (*.mrpack, *.zip)"));
    filter.add_pattern("*.mrpack");
    filter.add_pattern("*.zip");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title("选择整合包文件")
        .accept_label("选择")
        .filters(&filters)
        .build();
    dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            on_pick(path);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::safe_modpack_file_name;

    #[test]
    fn downloaded_file_name_keeps_only_the_file_component() {
        assert_eq!(safe_modpack_file_name("pack.mrpack"), "pack.mrpack");
        assert_eq!(safe_modpack_file_name("../pack.zip"), "pack.zip");
        assert_eq!(safe_modpack_file_name("  "), "modpack.mrpack");
    }
}
