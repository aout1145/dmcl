//! 本地内容详情对话框：展示图标、名称、版本、描述与各平台项目页链接，并提供升级与删除入口。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{ContentType, IdentifiedVersion, Providers};
use dmcl_game::VersionRef;
use dmcl_mirror::Source;

use super::Emit;
use super::TaskGuard;
use super::scan::PlatformLink;
use super::upgrade::{AvailableUpdate, check_available_update};
use crate::gui::gtk4::widgets::online_icon::{
    IconCache, OnlineIcon, decode_texture, spawn_icon_load,
};
use crate::gui::gtk4::{dialog_scroll_content, set_dialog_bottom_margins};

pub(crate) struct ContentDetailInit {
    pub(crate) window: gtk::Window,
    pub(crate) title: String,
    pub(crate) version: Option<String>,
    pub(crate) description: String,
    pub(crate) filename: String,
    pub(crate) disabled: bool,
    pub(crate) icon: Option<Vec<u8>>,
    pub(crate) icon_url: Option<String>,
    pub(crate) icon_name: &'static str,
    pub(crate) links: Vec<PlatformLink>,
    pub(crate) upgrade_enabled: bool,
    pub(crate) delete_enabled: bool,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
}

#[derive(Debug)]
pub(crate) enum ContentDetailOut {
    Upgrade,
    Delete,
    Closed,
}

#[derive(Debug)]
pub(crate) enum ContentDetailMsg {
    Upgrade,
    Delete,
    Closed,
    Icon(Option<gtk::gdk::Texture>),
    SetUpgradeEnabled(bool),
    SetDeleteEnabled(bool),
    /// 后台检查到可用更新，参数为「旧版本 → 新版本」。
    UpdateFound(String),
}

/// 详情模块收到的消息。
#[derive(Debug)]
pub(crate) enum DetailMsg {
    /// 详情窗口的输出。
    Out {
        path: PathBuf,
        out: ContentDetailOut,
    },
    /// 静默更新检查完成，结果供点击升级时复用。
    UpdateFound {
        path: PathBuf,
        update: Box<AvailableUpdate>,
    },
}

/// 打开详情窗口所需的一次性上下文。
pub(super) struct DetailOpen {
    pub window: gtk::Window,
    pub path: PathBuf,
    pub title: String,
    pub version: Option<String>,
    pub description: String,
    pub disabled: bool,
    pub icon: Option<Vec<u8>>,
    pub icon_url: Option<String>,
    pub icon_name: &'static str,
    pub links: Vec<PlatformLink>,
    pub upgrade_enabled: bool,
    pub delete_enabled: bool,
    pub kind: ContentType,
    pub reference: VersionRef,
    pub source: Source,
    pub icons: IconCache,
    pub providers: Arc<Providers>,
    pub identified: Option<IdentifiedVersion>,
    pub can_upgrade: bool,
}

/// 详情窗口交给页面协调的动作。
#[derive(Debug)]
pub(super) enum DetailOutcome {
    Upgrade {
        path: PathBuf,
        cached_update: Option<Box<AvailableUpdate>>,
    },
    Delete {
        path: PathBuf,
    },
}

/// 详情对话框控制器及其对应的本地文件路径。
struct DetailState {
    controller: Controller<ContentDetailDialog>,
    path: PathBuf,
    /// 静默更新检查已发现的结果；点击升级时交给检查任务复用。
    update: Option<AvailableUpdate>,
    /// 打开详情后静默检查更新的后台任务；关闭或升级时随状态一起中止。
    _update_check: Option<TaskGuard>,
}

/// 详情会话：持有当前详情窗口与静默更新检查。
#[derive(Default)]
pub(super) struct DetailSession {
    state: Option<DetailState>,
}

impl DetailSession {
    pub(super) fn is_open(&self) -> bool {
        self.state.is_some()
    }

    pub(super) fn path(&self) -> Option<&Path> {
        self.state.as_ref().map(|state| state.path.as_path())
    }

    pub(super) fn open(&mut self, request: DetailOpen, emit: Emit<DetailMsg>) -> bool {
        if self.state.is_some() {
            return false;
        }
        let DetailOpen {
            window,
            path,
            title,
            version,
            description,
            disabled,
            icon,
            icon_url,
            icon_name,
            links,
            upgrade_enabled,
            delete_enabled,
            kind,
            reference,
            source,
            icons,
            providers,
            identified,
            can_upgrade,
        } = request;
        let filename = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (dialog_sender, dialog_receiver) = relm4::channel::<DetailMsg>();
        let out_path = path.clone();
        let controller = ContentDetailDialog::builder()
            .launch(ContentDetailInit {
                window,
                title,
                version,
                description,
                filename,
                disabled,
                icon,
                icon_url,
                icon_name,
                links,
                upgrade_enabled,
                delete_enabled,
                source,
                icons,
            })
            .forward(&dialog_sender, move |out| DetailMsg::Out {
                path: out_path.clone(),
                out,
            });
        let forward_emit = Arc::clone(&emit);
        relm4::spawn_local(async move {
            while let Some(message) = dialog_receiver.recv().await {
                forward_emit(message);
            }
        });
        let update_check = can_upgrade
            .then(|| {
                identified.map(|identified| {
                    let providers = Arc::clone(&providers);
                    let check_path = path.clone();
                    let emit = Arc::clone(&emit);
                    TaskGuard(relm4::spawn(async move {
                        if let Ok(Some(update)) =
                            check_available_update(&providers, kind, reference, identified).await
                        {
                            emit(DetailMsg::UpdateFound {
                                path: check_path,
                                update: Box::new(update),
                            });
                        }
                    }))
                })
            })
            .flatten();
        self.state = Some(DetailState {
            controller,
            path,
            update: None,
            _update_check: update_check,
        });
        true
    }

    pub(super) fn handle(&mut self, message: DetailMsg) -> Option<DetailOutcome> {
        match message {
            DetailMsg::Out { path, out } => match out {
                ContentDetailOut::Closed => {
                    if self.state.as_ref().is_some_and(|state| state.path == path) {
                        self.state = None;
                    }
                    None
                }
                ContentDetailOut::Upgrade => {
                    let cached_update = self.state.as_ref().and_then(|state| {
                        (state.path == path)
                            .then(|| state.update.clone().map(Box::new))
                            .flatten()
                    });
                    Some(DetailOutcome::Upgrade {
                        path,
                        cached_update,
                    })
                }
                ContentDetailOut::Delete => Some(DetailOutcome::Delete { path }),
            },
            DetailMsg::UpdateFound { path, update } => {
                if let Some(state) = self.state.as_mut()
                    && state.path == path
                {
                    let text = format!("{} → {}", update.current_version, update.new_version);
                    state.update = Some(*update);
                    let _ = state
                        .controller
                        .sender()
                        .send(ContentDetailMsg::UpdateFound(text));
                }
                None
            }
        }
    }

    pub(super) fn close_path(&mut self, path: &Path) -> bool {
        if self.state.as_ref().is_some_and(|state| state.path == path) {
            if let Some(state) = self.state.take() {
                state.controller.widget().close();
            }
            true
        } else {
            false
        }
    }

    pub(super) fn sync_upgrade_enabled(&self, enabled: bool) {
        if let Some(state) = &self.state {
            let _ = state
                .controller
                .sender()
                .send(ContentDetailMsg::SetUpgradeEnabled(enabled));
        }
    }

    pub(super) fn sync_delete_enabled(&self, enabled: bool) {
        if let Some(state) = &self.state {
            let _ = state
                .controller
                .sender()
                .send(ContentDetailMsg::SetDeleteEnabled(enabled));
        }
    }
}

pub(crate) struct ContentDetailDialog {
    dialog_title: String,
    title: String,
    version: Option<String>,
    description: String,
    filename_text: String,
    disabled: bool,
    upgrade_text: Option<String>,
    upgrade_enabled: bool,
    delete_enabled: bool,
    icon: OnlineIcon,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for ContentDetailDialog {
    type Init = ContentDetailInit;
    type Input = ContentDetailMsg;
    type Output = ContentDetailOut;

    view! {
        adw::Dialog {
            set_title: &model.dialog_title,
            set_content_width: 520,
            set_content_height: 480,
            connect_closed[sender] => move |_| {
                sender.input(ContentDetailMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_vexpand: true,

                    gtk::ScrolledWindow {
                        set_vexpand: true,
                        set_hscrollbar_policy: gtk::PolicyType::Never,

                        dialog_scroll_content(18) {
                            gtk::Box {
                                set_orientation: gtk::Orientation::Horizontal,
                                set_spacing: 16,

                                #[local_ref]
                                icon_widget -> gtk::Box {
                                    set_valign: gtk::Align::Start,
                                    set_margin_top: 8,
                                },

                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    set_spacing: 4,
                                    set_hexpand: true,
                                    set_valign: gtk::Align::Start,

                                    gtk::Box {
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 8,

                                        gtk::Label {
                                            set_xalign: 0.0,
                                            set_wrap: false,
                                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                                            set_tooltip_text: Some(&model.title),
                                            set_valign: gtk::Align::Baseline,
                                            add_css_class: "title-1",
                                            set_use_markup: false,
                                            set_label: &model.title,
                                        },

                                        gtk::Label {
                                            set_valign: gtk::Align::Baseline,
                                            add_css_class: "dim-label",
                                            set_use_markup: false,
                                            #[watch]
                                            set_visible: model.version.is_some(),
                                            #[watch]
                                            set_label: model.version.as_deref().unwrap_or_default(),
                                        },

                                        gtk::Label {
                                            set_label: "已禁用",
                                            add_css_class: "dmcl-content-badge",
                                            add_css_class: "dim-label",
                                            set_valign: gtk::Align::Center,
                                            #[watch]
                                            set_visible: model.disabled,
                                        },
                                    },

                                    gtk::Label {
                                        set_xalign: 0.0,
                                        set_wrap: true,
                                        set_use_markup: false,
                                        set_label: &model.description,
                                        #[watch]
                                        set_visible: !model.description.is_empty(),
                                    },

                                    gtk::Label {
                                        set_xalign: 0.0,
                                        add_css_class: "caption",
                                        add_css_class: "dim-label",
                                        set_use_markup: false,
                                        set_label: &model.filename_text,
                                        #[watch]
                                        set_visible: !model.filename_text.is_empty(),
                                    },
                                },
                            },

                            adw::PreferencesGroup {
                                #[watch]
                                set_visible: model.upgrade_text.is_some(),

                                adw::ActionRow {
                                    set_title: "可以升级",
                                    #[watch]
                                    set_subtitle: model.upgrade_text.as_deref().unwrap_or_default(),
                                    set_activatable: true,
                                    #[watch]
                                    set_sensitive: model.upgrade_enabled,
                                    connect_activated[sender] => move |_| {
                                        sender.input(ContentDetailMsg::Upgrade);
                                    },
                                    add_suffix = &gtk::Button {
                                        add_css_class: "suggested-action",
                                        set_label: "升级",
                                        set_valign: gtk::Align::Center,
                                        #[watch]
                                        set_sensitive: model.upgrade_enabled,
                                        connect_clicked[sender] => move |_| {
                                            sender.input(ContentDetailMsg::Upgrade);
                                        },
                                    },
                                },
                            },

                            #[local_ref]
                            links_group -> adw::PreferencesGroup {},
                        },
                    },

                    #[name(delete_actions)]
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,
                        set_halign: gtk::Align::End,
                        set_margin_top: 6,

                        gtk::Button::with_label("删除") {
                            add_css_class: "destructive-action",
                            #[watch]
                            set_sensitive: model.delete_enabled,
                            connect_clicked[sender] => move |_| {
                                sender.input(ContentDetailMsg::Delete);
                            },
                        },
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let ContentDetailInit {
            window,
            title,
            version,
            description,
            filename,
            disabled,
            icon,
            icon_url,
            icon_name,
            links,
            upgrade_enabled,
            delete_enabled,
            source,
            icons,
        } = init;

        let dialog_title = if title.trim().is_empty() {
            "内容详情".to_string()
        } else {
            format!("{} 详情", title.trim())
        };
        let version = version
            .map(|version| version.trim().to_string())
            .filter(|version| !version.is_empty());
        let filename_text = if filename.trim().is_empty() {
            String::new()
        } else {
            format!("文件：{filename}")
        };

        let header_icon = OnlineIcon::new(72, 72, icon_name, 48);
        if let Some(bytes) = icon {
            let sender = sender.clone();
            relm4::spawn(async move {
                let icon = relm4::spawn_blocking(move || decode_texture(bytes).1)
                    .await
                    .ok()
                    .flatten();
                let _ = sender.input_sender().send(ContentDetailMsg::Icon(icon));
            });
        }
        if let Some(url) = icon_url {
            let sender = sender.clone();
            spawn_icon_load(source, icons, url, move |icon| {
                let _ = sender.input_sender().send(ContentDetailMsg::Icon(icon));
            });
        }

        let links_group = build_links(&links);
        let model = Self {
            dialog_title,
            title,
            version,
            description,
            filename_text,
            disabled,
            upgrade_text: None,
            upgrade_enabled,
            delete_enabled,
            icon: header_icon,
        };
        let icon_widget = model.icon.widget().clone();
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.delete_actions);
        let dialog = root;
        glib::idle_add_local_once(move || dialog.present(Some(&window)));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ContentDetailMsg::Upgrade => {
                if self.upgrade_text.is_some() && self.upgrade_enabled {
                    self.upgrade_enabled = false;
                    let _ = sender.output(ContentDetailOut::Upgrade);
                }
            }
            ContentDetailMsg::Delete => {
                if self.delete_enabled {
                    self.delete_enabled = false;
                    let _ = sender.output(ContentDetailOut::Delete);
                }
            }
            ContentDetailMsg::Closed => {
                let _ = sender.output(ContentDetailOut::Closed);
            }
            ContentDetailMsg::Icon(icon) => {
                self.icon.set_icon(icon.as_ref());
            }
            ContentDetailMsg::SetUpgradeEnabled(enabled) => {
                self.upgrade_enabled = enabled;
            }
            ContentDetailMsg::SetDeleteEnabled(enabled) => {
                self.delete_enabled = enabled;
            }
            ContentDetailMsg::UpdateFound(text) => {
                self.upgrade_text = Some(text);
            }
        }
    }
}

fn build_links(links: &[PlatformLink]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().build();
    if links.is_empty() {
        group.set_visible(false);
        return group;
    }
    for link in links {
        let row = adw::ActionRow::builder()
            .title(format!("在 {} 查看", link.provider.display_name()))
            .subtitle(&link.url)
            .subtitle_lines(1)
            .activatable(true)
            .build();
        row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        let url = link.url.clone();
        row.connect_activated(move |_| open_uri(&url));
        group.add(&row);
    }
    group
}

fn open_uri(uri: &str) {
    let launcher = gtk::UriLauncher::new(uri);
    launcher.launch(
        relm4::main_adw_application().active_window().as_ref(),
        None::<&gtk::gio::Cancellable>,
        |_| {},
    );
}
