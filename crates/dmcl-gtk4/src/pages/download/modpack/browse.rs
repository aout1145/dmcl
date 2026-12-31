//! 在线整合包浏览页：浏览 Modrinth / CurseForge 整合包，选中版本后先下载到临时目录，
//! 再弹出与本地导入相同的模态对话框安装。
//!
//! 下载走单任务状态对话框（`Shell::run_in_dialog`）；下载完成后启动
//! [`ModpackImportDialog`]，临时归档目录由导入对话框持有并在取消或安装任务结束后清理。

use std::path::PathBuf;
use std::rc::Rc;

use anyhow::Result;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{ContentType, ProjectSummary, VersionSummary};
use dmcl_modpack::ModpackOrigin;

use super::dialog::{ModpackImportDialog, ModpackImportInit, ModpackImportOut};
use super::prepare_modpack_download;
use crate::app::page_host::{Page, PageInit, TabTitle};
use crate::app::{ConfigRef, PageToast, Shell, config_store};
use crate::pages::browse::content::{
    ContentBrowser, ContentBrowserInit, ContentBrowserMsg, ContentBrowserOut,
};
use crate::pages::download::content::content_providers;
use crate::widgets::online_icon::icon_cache;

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
    pending_origin: Option<ModpackOrigin>,
}

impl Drop for ModpackBrowsePage {
    fn drop(&mut self) {
        if let Some(dir) = self.pending_temp_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl ModpackBrowsePage {
    fn start_download(
        &mut self,
        summary: ProjectSummary,
        version: VersionSummary,
        sender: &ComponentSender<Self>,
    ) {
        if self.downloading || self.import_dialog.is_some() {
            return;
        }
        let prepared = match prepare_modpack_download(&self.config, &summary.name, &version) {
            Ok(prepared) => prepared,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法下载整合包：{err:#}"));
                return;
            }
        };
        let icon_url = summary.icon_url;
        let origin = ModpackOrigin {
            project_id: summary.project.id,
            version_id: version.id,
            page_url: (!summary.page_url.trim().is_empty()).then_some(summary.page_url),
            icon_url: icon_url.clone(),
        };
        self.download_generation = self.download_generation.wrapping_add(1);
        let generation = self.download_generation;
        self.downloading = true;
        self.pending_temp_dir = Some(prepared.dir);
        self.pending_icon_url = icon_url;
        self.pending_origin = Some(origin);
        let handle = self.shell.run_in_dialog(prepared.task_name, prepared.graph);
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
        let origin = self.pending_origin.take();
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
                        origin,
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
            pending_origin: None,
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
