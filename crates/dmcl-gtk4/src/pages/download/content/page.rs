//! 内容下载页组件视图、初始化与消息分发。

use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::ChangeContext;

use super::install::InstallFlow;
use super::{
    ContentCmd, ContentDownloadArgs, ContentDownloadPage, ContentMsg, content_icon_name,
    content_providers, download_tab_title, instance_loader_id,
};
use crate::app::page_host::PageInit;
use crate::app::{PageToast, Shell, config_store};
use crate::pages::browse::content::{
    ContentBrowser, ContentBrowserInit, ContentBrowserMsg, ContentBrowserOut,
};
use crate::pages::settings::effective_game_dir;
use crate::widgets::online_icon::icon_cache;

#[relm4::component(pub(crate))]
impl Component for ContentDownloadPage {
    type Init = PageInit<(Rc<Shell>, adw::ApplicationWindow, ContentDownloadArgs)>;
    type Input = ContentMsg;
    type Output = ();
    type CommandOutput = ContentCmd;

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
            args: (shell, app_window, args),
        } = init;
        let ContentDownloadArgs {
            reference,
            kind,
            game_version,
            loader,
        } = args;
        let window: gtk::Window = app_window.upcast();
        let page_toast = PageToast::new(&root_widget);
        let config = config_store::store().config();
        let (game_dir, _) = {
            let config = config.read();
            effective_game_dir(&config, &reference.root, &reference.name)
        };
        let install_dir = game_dir.join(kind.dir());
        let (source, providers) = {
            let config = config.read();
            let source = config.download_source();
            let curseforge_api_key = config.download.curseforge_api_key().map(str::to_owned);
            let providers = content_providers(&source, curseforge_api_key.as_deref());
            (source, providers)
        };
        let instance_game_version = game_version.clone();
        let instance_loader = instance_loader_id(kind, loader);
        let concurrency = config.read().download.max_connections.max(1);
        let installed_context = ChangeContext {
            providers: (*providers).clone(),
            kind,
            install_dir: install_dir.clone(),
            game_version: instance_game_version.clone(),
            loader: instance_loader.clone(),
        };
        let browser = ContentBrowser::builder()
            .launch(ContentBrowserInit {
                shell: Rc::clone(&shell),
                window: window.clone(),
                kind,
                game_version,
                loader,
                source: source.clone(),
                providers: Arc::clone(&providers),
                icons: icon_cache(),
                concurrency,
                installed_context: Some(installed_context),
            })
            .forward(sender.input_sender(), |out| match out {
                ContentBrowserOut::Chosen { summary, version } => {
                    ContentMsg::Chosen { summary, version }
                }
            });
        let browser_widget = browser.widget().clone();
        let model = ContentDownloadPage {
            shell,
            config,
            page_toast,
            window,
            tab,
            reference,
            install_dir,
            kind,
            instance_game_version,
            instance_loader,
            source,
            providers,
            browser,
            install: InstallFlow::default(),
        };
        model
            .tab
            .set_title(&download_tab_title(model.kind, &model.reference.name));
        model.tab.set_icon_name(content_icon_name(model.kind));

        let widgets = view_output!();

        // 目录监听在首条消息里启动，避免 init 里直接跑异步任务。
        sender.input(ContentMsg::Started);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            ContentMsg::Started => self.restart_watch(&sender),
            ContentMsg::SetInstance { name } => self.handle_set_instance(name, &sender),
            ContentMsg::Chosen { summary, version } => {
                self.open_change_dialog(*summary, *version, &sender);
            }
            ContentMsg::Install(message) => self.handle_install(message, &sender),
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            ContentCmd::CleanupFailed(error) => {
                self.shell.page_toast(
                    &self.page_toast,
                    &format!("下载完成，但移除旧文件失败：{error}"),
                );
            }
            ContentCmd::ContentDirChanged => {
                let _ = self
                    .browser
                    .sender()
                    .send(ContentBrowserMsg::ContentDirChanged);
            }
        }
    }
}
