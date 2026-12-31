//! 在线整合包浏览页：浏览 Modrinth / CurseForge 整合包，选中版本后先下载到临时目录，
//! 再弹出与本地导入相同的模态对话框安装。
//!
//! 下载走单任务状态对话框（`Shell::run_in_dialog`）；下载完成后启动
//! [`ModpackImportDialog`]，临时归档目录由导入对话框持有并在取消或安装任务结束后清理。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, anyhow};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{ContentType, ProjectSummary, VersionSummary, effective_api_key};
use dmcl_game::GameFilesOptions;
use dmcl_mirror::Source;
use dmcl_task::{TaskGraph, TaskGraphBuilder, task_fn};

use super::dialog::{ModpackImportDialog, ModpackImportInit, ModpackImportOut};
use crate::app::page_host::{Page, PageInit, TabTitle};
use crate::app::{ConfigRef, PageToast, Shell, config_store};
use crate::pages::browse::content::{
    ContentBrowser, ContentBrowserInit, ContentBrowserMsg, ContentBrowserOut,
};
use crate::pages::download::content::{content_providers, download_item_for_version};
use crate::widgets::online_icon::icon_cache;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub(crate) enum ModpackBrowseMsg {
    Chosen {
        summary: Box<ProjectSummary>,
        version: Box<VersionSummary>,
    },
    Import(ModpackImportOut),
}

#[derive(Debug)]
pub(crate) enum ModpackBrowseCmd {
    Downloaded {
        generation: u64,
        result: Result<PathBuf, String>,
    },
}

pub(crate) struct ModpackBrowsePage {
    tab: TabTitle,
    shell: Rc<Shell>,
    page_toast: PageToast,
    config: ConfigRef,
    root_path: PathBuf,
    categories: Vec<String>,
    browser: Controller<ContentBrowser>,
    import_dialog: Option<Controller<ModpackImportDialog>>,
    download_generation: u64,
    downloading: bool,
    pending_temp_dir: Option<PathBuf>,
    pending_icon_url: Option<String>,
}

impl Drop for ModpackBrowsePage {
    fn drop(&mut self) {
        if let Some(dir) = self.pending_temp_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn temp_modpack_dir() -> PathBuf {
    let sequence = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("dacite-modpack-{}-{sequence}", std::process::id()))
}

fn safe_modpack_file_name(file_name: &str) -> String {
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
    item: dmcl_download::DownloadItem,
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

impl ModpackBrowsePage {
    fn download_setup(&self) -> (Source, GameFilesOptions, Option<String>) {
        let config = self.config.read();
        let source = config.download_source();
        let game = config.game_files_options(source.clone());
        let curseforge_api_key =
            effective_api_key(config.download.curseforge_api_key()).map(str::to_owned);
        (source, game, curseforge_api_key)
    }

    fn start_download(
        &mut self,
        summary: ProjectSummary,
        version: VersionSummary,
        sender: &ComponentSender<Self>,
    ) {
        if self.downloading || self.import_dialog.is_some() {
            return;
        }
        let dir = temp_modpack_dir();
        let file = match version.primary_file() {
            Some(file) => file,
            None => {
                self.shell
                    .page_toast(&self.page_toast, "该整合包版本没有可下载的文件");
                return;
            }
        };
        let save_to = dir.join(safe_modpack_file_name(&file.filename));
        let (source, game, curseforge_api_key) = self.download_setup();
        let item = match download_item_for_version(
            &version,
            &summary.name,
            save_to,
            &source,
            curseforge_api_key.as_deref(),
        ) {
            Ok(item) => item,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法下载整合包：{err:#}"));
                return;
            }
        };
        let task_name = format!("下载 {}", summary.name);
        let graph = match download_modpack_task(game, item, task_name.clone()) {
            Ok(graph) => graph,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法下载整合包：{err:#}"));
                return;
            }
        };
        self.download_generation = self.download_generation.wrapping_add(1);
        let generation = self.download_generation;
        self.downloading = true;
        self.pending_temp_dir = Some(dir);
        self.pending_icon_url = summary.icon_url;
        let handle = self.shell.run_in_dialog(task_name, graph);
        sender.command(move |out, _| async move {
            let result = handle.finished().await.map(|path| (*path).clone());
            let _ = out.send(ModpackBrowseCmd::Downloaded { generation, result });
        });
    }

    fn handle_downloaded(
        &mut self,
        generation: u64,
        result: Result<PathBuf, String>,
        sender: &ComponentSender<Self>,
    ) {
        if generation != self.download_generation {
            return;
        }
        self.downloading = false;
        let dir = self.pending_temp_dir.take();
        let icon_url = self.pending_icon_url.take();
        match result {
            Ok(path) => {
                let controller = ModpackImportDialog::builder()
                    .launch(ModpackImportInit {
                        shell: Rc::clone(&self.shell),
                        root_path: self.root_path.clone(),
                        categories: self.categories.clone(),
                        path,
                        cleanup_dir: dir,
                        icon_url,
                    })
                    .forward(sender.input_sender(), ModpackBrowseMsg::Import);
                self.import_dialog = Some(controller);
            }
            Err(err) => {
                if let Some(dir) = dir {
                    let _ = std::fs::remove_dir_all(dir);
                }
                self.shell
                    .page_toast(&self.page_toast, &format!("下载整合包失败：{err}"));
            }
        }
    }
}

#[relm4::component(pub(crate))]
impl Component for ModpackBrowsePage {
    type Init = PageInit<(Rc<Shell>, adw::ApplicationWindow, PathBuf, Vec<String>)>;
    type Input = ModpackBrowseMsg;
    type Output = ();
    type CommandOutput = ModpackBrowseCmd;

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_vexpand: true,
            set_hexpand: true,

            #[local_ref]
            browser_widget -> gtk::Overlay {
                set_vexpand: true,
                set_hexpand: true,
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let PageInit {
            tab,
            args: (shell, app_window, root_path, categories),
        } = init;
        tab.set_title("安装整合包");
        tab.set_icon_name("folder-download-symbolic");
        let page_toast = PageToast::new(&root_widget);
        let config = config_store::store().config();
        let (source, curseforge_api_key) = {
            let config = config.read();
            let source = config.download_source();
            let curseforge_api_key = config.download.curseforge_api_key().map(str::to_owned);
            (source, curseforge_api_key)
        };
        let providers = content_providers(&source, curseforge_api_key.as_deref());
        let concurrency = config.read().download.max_connections.max(1);
        let window: gtk::Window = app_window.upcast();
        let browser = ContentBrowser::builder()
            .launch(ContentBrowserInit {
                shell: Rc::clone(&shell),
                window,
                kind: ContentType::Modpack,
                game_version: None,
                loader: None,
                source,
                providers,
                icons: icon_cache(),
                concurrency,
                installed_context: None,
            })
            .forward(sender.input_sender(), |out| match out {
                ContentBrowserOut::Chosen { summary, version } => {
                    ModpackBrowseMsg::Chosen { summary, version }
                }
            });
        let browser_widget = browser.widget().clone();
        let model = ModpackBrowsePage {
            tab,
            shell,
            page_toast,
            config,
            root_path,
            categories,
            browser,
            import_dialog: None,
            download_generation: 0,
            downloading: false,
            pending_temp_dir: None,
            pending_icon_url: None,
        };
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            ModpackBrowseMsg::Chosen { summary, version } => {
                let _ = self.browser.sender().send(ContentBrowserMsg::CloseDetail);
                self.start_download(*summary, *version, &sender);
            }
            ModpackBrowseMsg::Import(out) => match out {
                ModpackImportOut::Submitted => {
                    let tab = self.tab.clone();
                    glib::idle_add_local_once(move || tab.close());
                }
                ModpackImportOut::Closed => {
                    self.import_dialog = None;
                }
            },
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            ModpackBrowseCmd::Downloaded { generation, result } => {
                self.handle_downloaded(generation, result, &sender);
            }
        }
    }
}

impl Page for ModpackBrowsePage {
    type Args = (Rc<Shell>, adw::ApplicationWindow, PathBuf, Vec<String>);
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
