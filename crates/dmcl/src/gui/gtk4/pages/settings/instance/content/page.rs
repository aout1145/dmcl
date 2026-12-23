//! 内容管理页组件：视图、初始化与消息分发。

use dmcl_content::ContentType;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use super::detail::DetailSession;
use super::files::{FileActions, FilesOutcome};
use super::header::{ContentHeader, ContentHeaderInit, ContentHeaderOut, HeaderView};
use super::scan::ContentLibrary;
use super::upgrade::{UpgradeFlow, UpgradeMsg};
use super::{
    ContentAccess, ContentInit, ContentMsg, ContentOut, ContentPage, ContentPageCmd,
    effective_game_dir,
};
use crate::gui::gtk4::app::config_store;
use crate::gui::gtk4::pages::download::content::content_providers;
use crate::gui::gtk4::widgets::content_list::{
    ContentAction, ContentList, ContentListInit, ContentListMsg, ContentListOut,
};
use crate::gui::gtk4::widgets::online_icon::icon_cache;

#[relm4::component(pub(crate))]
impl Component for ContentPage {
    type Init = ContentInit;
    type Input = ContentMsg;
    type Output = ContentOut;
    type CommandOutput = ContentPageCmd;

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_vexpand: true,

            gtk::Overlay {
                set_vexpand: true,

                adw::PreferencesPage {
                    #[local_ref]
                    list_group -> adw::PreferencesGroup {},
                },

                // 列表为空时叠在页面下方显示空状态；标题与操作按钮仍由
                // PreferencesGroup 正常渲染并随列表一起滚动。
                add_overlay = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 8,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    set_margin_top: 64,
                    #[watch]
                    set_visible: model.loading() && !model.has_items(),

                    adw::Spinner {
                        set_valign: gtk::Align::Center,
                    },

                    gtk::Label {
                        add_css_class: "dim-label",
                        set_label: "正在读取…",
                    },
                },

                add_overlay = &adw::StatusPage {
                    set_margin_top: 64,
                    set_valign: gtk::Align::Fill,
                    #[watch]
                    set_visible: !model.loading() && !model.has_items(),
                    #[watch]
                    set_icon_name: Some(model.empty_icon()),
                    #[watch]
                    set_title: model.empty_title(),
                    #[watch]
                    set_description: model.empty_description(),
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let ContentInit {
            root_path,
            name,
            spec,
            shell,
            page_toast,
        } = init;
        let config = config_store::store().config();
        let (game_dir, isolated) = {
            let config = config.read();
            effective_game_dir(&config, &root_path, &name)
        };
        let access = ContentAccess {
            kind: spec.kind,
            isolated,
            has_loader: if spec.kind == ContentType::Mod {
                None
            } else {
                Some(true)
            },
        };

        let (source, providers) = {
            let config = config.read();
            let source = config.download_source();
            let curseforge_api_key = config.download.curseforge_api_key().map(str::to_owned);
            let providers = content_providers(&source, curseforge_api_key.as_deref());
            (source, providers)
        };
        let concurrency = config.read().download.max_connections.max(1);
        let list = ContentList::builder()
            .launch(ContentListInit {
                activatable: true,
                show_toggle: true,
                source: source.clone(),
                icons: icon_cache(),
                concurrency,
            })
            .forward(sender.input_sender(), ContentMsg::ListOut);
        list.widget().set_title(spec.title);
        list.widget().set_description(Some(spec.description));

        let header = ContentHeader::builder()
            .launch(ContentHeaderInit {
                kind: spec.kind,
                view: HeaderView::new(access, true, false, false, true),
            })
            .forward(sender.input_sender(), ContentMsg::Header);
        list.widget().set_header_suffix(Some(header.widget()));

        let content_dir = game_dir.join(spec.kind.dir());
        let (watch_tx, _) = tokio::sync::watch::channel(content_dir.clone());
        let library = ContentLibrary::new(content_dir, spec.kind);
        let model = Self {
            config,
            shell,
            page_toast,
            root_path,
            name,
            spec,
            game_dir,
            access,
            source,
            providers,
            list,
            header,
            library,
            detail: DetailSession::default(),
            files: FileActions::default(),
            upgrade: UpgradeFlow::default(),
            loader_generation: 0,
            watch_tx,
            watch_started: false,
        };
        let list_group = model.list.widget().clone();
        let widgets = view_output!();

        let input = sender.input_sender().clone();
        root_widget.connect_map(move |_| {
            let _ = input.send(ContentMsg::Shown);
        });
        let input = sender.input_sender().clone();
        root_widget.connect_unmap(move |_| {
            let _ = input.send(ContentMsg::Hidden);
        });

        model.sync_controls();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            ContentMsg::Header(out) => match out {
                ContentHeaderOut::Download => self.download(&sender),
                ContentHeaderOut::UpgradeAll => self.handle_upgrade(UpgradeMsg::All, &sender),
                ContentHeaderOut::OpenFolder => self.open_folder(),
            },
            ContentMsg::Shown => {
                self.library.set_visible(true);
                // 版本隔离可能在「启动」页改过，这里同步一次；目录变了才重扫。
                let (game_dir, isolated) = {
                    let config = self.config.read();
                    effective_game_dir(&config, &self.root_path, &self.name)
                };
                let dir_changed = game_dir != self.game_dir;
                if isolated != self.access.isolated || dir_changed {
                    self.access.isolated = isolated;
                    self.library.mark_stale();
                }
                if dir_changed {
                    self.game_dir = game_dir;
                    let dir = self.content_dir();
                    self.library.set_content_dir(dir.clone());
                    self.watch_tx.send_replace(dir);
                }
                self.start_watch_if_needed(&sender);
                self.refresh_loader(&sender);
                // 上次扫描失败后，下次显示时再试一次。
                if self.library.error().is_some() {
                    self.library.mark_stale();
                }
            }
            ContentMsg::Hidden => self.library.set_visible(false),
            ContentMsg::Renamed(name) => {
                self.name = name;
                self.library.mark_stale();
                self.refresh_loader(&sender);
            }
            ContentMsg::Reload => self.library.mark_stale(),
            ContentMsg::ListOut(out) => match out {
                ContentListOut::Activated(index) => self.open_detail(index, &sender),
                ContentListOut::Action {
                    index,
                    action: ContentAction::ToggleDisabled,
                } => self.toggle_disabled(index, &sender),
                ContentListOut::NearEnd => {}
            },
            ContentMsg::Files(message) => self.handle_files_message(message, &sender),
            ContentMsg::Upgrade(message) => self.handle_upgrade(message, &sender),
            ContentMsg::Detail(message) => self.handle_detail(message, &sender),
        }
        self.reload_if_idle(&sender);
        self.sync_controls();
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            ContentPageCmd::Watched => self.library.mark_stale(),
            ContentPageCmd::ScanLoaded { generation, result } => {
                if let Some(items) = self.library.handle_loaded(generation, result) {
                    let _ = self.list.sender().send(ContentListMsg::SetItems(items));
                }
            }
            ContentPageCmd::LoaderDetected {
                generation,
                has_loader,
            } => {
                if generation == self.loader_generation {
                    self.access.has_loader = Some(has_loader);
                }
            }
            ContentPageCmd::Files(outcome) => {
                let outcome = match outcome {
                    FilesOutcome::Toggled {
                        action,
                        title,
                        result,
                    } => self.files.finish_toggle(action, title, result),
                    FilesOutcome::Deleted {
                        path,
                        title,
                        result,
                    } => self.files.finish_delete(path, title, result),
                };
                self.handle_files_outcome(outcome);
            }
            ContentPageCmd::UpgradeChecked { id, result } => {
                let context = self.upgrade_context();
                if let Some(check) = self.upgrade.on_checked(id, result, &context) {
                    self.show_upgrade_dialog(check, &sender);
                }
            }
            ContentPageCmd::UpgradeDone {
                count,
                cleanup_error,
            } => {
                self.upgrade.finish_running();
                match cleanup_error {
                    Some(err) => self.shell.page_toast(
                        &self.page_toast,
                        &format!("升级完成，但移除旧文件失败：{err}"),
                    ),
                    None => self
                        .shell
                        .page_toast(&self.page_toast, &format!("已升级 {count} 项内容")),
                }
                self.library.mark_stale();
            }
            ContentPageCmd::UpgradeFailed {
                error,
                rollback_error,
            } => {
                self.upgrade.finish_running();
                let text = match (is_cancelled_error(&error), rollback_error) {
                    (true, Some(err)) => format!("升级已取消，但清理未完成文件失败：{err}"),
                    (true, None) => "升级已取消".to_string(),
                    (false, Some(err)) => format!("升级失败：{error}；清理未完成文件失败：{err}"),
                    (false, None) => format!("升级失败：{error}"),
                };
                self.shell.page_toast(&self.page_toast, &text);
                self.library.mark_stale();
            }
        }
        self.reload_if_idle(&sender);
        self.sync_controls();
    }
}

fn is_cancelled_error(error: &str) -> bool {
    error.contains("任务已取消")
}
