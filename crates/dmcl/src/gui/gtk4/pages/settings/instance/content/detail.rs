//! 本地内容详情对话框：展示图标、名称、版本、描述与各平台项目页链接，并提供升级与删除入口。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dmcl_content::{ContentType, IdentifiedVersion, Providers};
use dmcl_game::VersionRef;
use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use super::ContentMsg;
use super::scan::PlatformLink;
use super::upgrade::{AvailableUpdate, check_available_update};
use crate::gui::gtk4::widgets::online_icon::{IconCache, decode_texture, load_icon};
use crate::gui::gtk4::{dialog_scroll_content, set_dialog_bottom_margins};

/// 打开详情窗口所需的一次性上下文。
pub(super) struct ContentDetailInit {
    pub(super) path: PathBuf,
    pub(super) window: gtk::Window,
    pub(super) title: String,
    pub(super) version: Option<String>,
    pub(super) description: String,
    pub(super) filename: String,
    pub(super) disabled: bool,
    pub(super) icon: Option<Vec<u8>>,
    pub(super) icon_url: Option<String>,
    pub(super) icon_name: &'static str,
    pub(super) links: Vec<PlatformLink>,
    pub(super) upgrade_enabled: bool,
    pub(super) delete_enabled: bool,
    pub(super) kind: ContentType,
    pub(super) reference: VersionRef,
    pub(super) source: Source,
    pub(super) icons: IconCache,
    pub(super) providers: Arc<Providers>,
    pub(super) identified: Option<IdentifiedVersion>,
    pub(super) can_upgrade: bool,
}

#[derive(Debug)]
pub(crate) enum ContentDetailOut {
    Upgrade {
        cached_update: Option<Box<AvailableUpdate>>,
    },
    Delete,
    Closed,
}

#[derive(Debug)]
pub(crate) enum DetailMsg {
    Out {
        path: PathBuf,
        out: ContentDetailOut,
    },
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
}

/// 详情会话：持有当前详情窗口。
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

    pub(super) fn open(
        &mut self,
        init: ContentDetailInit,
        input: &relm4::Sender<ContentMsg>,
    ) -> bool {
        if self.state.is_some() {
            return false;
        }
        let path = init.path.clone();
        let out_path = path.clone();
        let controller = ContentDetailDialog::builder()
            .launch(init)
            .forward(input, move |out| {
                ContentMsg::Detail(DetailMsg::Out {
                    path: out_path.clone(),
                    out,
                })
            });
        self.state = Some(DetailState { controller, path });
        true
    }

    pub(super) fn handle(&mut self, message: DetailMsg) -> Option<DetailOutcome> {
        let DetailMsg::Out { path, out } = message;
        match out {
            ContentDetailOut::Closed => {
                if self.state.as_ref().is_some_and(|state| state.path == path) {
                    self.state = None;
                }
                None
            }
            ContentDetailOut::Upgrade { cached_update } => self
                .state
                .as_ref()
                .is_some_and(|state| state.path == path)
                .then_some(DetailOutcome::Upgrade {
                    path,
                    cached_update,
                }),
            ContentDetailOut::Delete => self
                .state
                .as_ref()
                .is_some_and(|state| state.path == path)
                .then_some(DetailOutcome::Delete { path }),
        }
    }

    pub(super) fn close_path(&mut self, path: &Path) {
        let Some(state) = &self.state else {
            return;
        };
        if state.path != path {
            return;
        }
        if state
            .controller
            .sender()
            .send(ContentDetailMsg::Close)
            .is_err()
        {
            self.state = None;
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

#[derive(Debug)]
enum ContentDetailMsg {
    Shown,
    Upgrade,
    Delete,
    Close,
    Closed,
    SetUpgradeEnabled(bool),
    SetDeleteEnabled(bool),
    RetryUpdate,
}

#[derive(Debug)]
enum ContentDetailCmd {
    Icon(Option<gdk::Texture>),
    UpdateChecked(Result<Option<Box<AvailableUpdate>>, String>),
}

#[derive(Debug, Default)]
enum UpdateState {
    #[default]
    Hidden,
    Checking,
    UpToDate,
    Failed,
    Available(Box<AvailableUpdate>),
}

struct ContentDetailDialog {
    dialog_title: String,
    title: String,
    version: Option<String>,
    description: String,
    filename_text: String,
    disabled: bool,
    upgrade_enabled: bool,
    delete_enabled: bool,
    icon_name: &'static str,
    texture: Option<gdk::Texture>,
    icon_bytes: Option<Vec<u8>>,
    icon_url: Option<String>,
    links: FactoryVecDeque<LinkRow>,
    source: Source,
    icons: IconCache,
    providers: Arc<Providers>,
    kind: ContentType,
    reference: VersionRef,
    identified: Option<IdentifiedVersion>,
    can_upgrade: bool,
    update_state: UpdateState,
    started: bool,
}

impl ContentDetailDialog {
    fn has_links(&self) -> bool {
        !self.links.is_empty()
    }

    fn update_visible(&self) -> bool {
        !matches!(self.update_state, UpdateState::Hidden)
    }

    fn update_title(&self) -> &'static str {
        match &self.update_state {
            UpdateState::Hidden | UpdateState::Checking => "正在检查更新…",
            UpdateState::UpToDate => "已是最新版本",
            UpdateState::Failed => "检查更新失败",
            UpdateState::Available(_) => "可以升级",
        }
    }

    fn update_subtitle(&self) -> String {
        match &self.update_state {
            UpdateState::Available(update) => {
                format!("{} → {}", update.current_version, update.new_version)
            }
            _ => String::new(),
        }
    }

    fn update_activatable(&self) -> bool {
        matches!(self.update_state, UpdateState::Available(_))
    }

    fn update_checking(&self) -> bool {
        matches!(self.update_state, UpdateState::Checking)
    }

    fn update_failed(&self) -> bool {
        matches!(self.update_state, UpdateState::Failed)
    }

    fn update_row_sensitive(&self) -> bool {
        !self.update_activatable() || self.upgrade_enabled
    }

    fn start_update_check(&mut self, sender: &ComponentSender<Self>) {
        if !self.can_upgrade {
            return;
        }
        let Some(identified) = self.identified.clone() else {
            return;
        };
        self.update_state = UpdateState::Checking;
        let providers = Arc::clone(&self.providers);
        let kind = self.kind;
        let reference = self.reference.clone();
        sender.oneshot_command(async move {
            let result = check_available_update(&providers, kind, reference, identified)
                .await
                .map(|update| update.map(Box::new))
                .map_err(|err| format!("{err:#}"));
            ContentDetailCmd::UpdateChecked(result)
        });
    }

    fn start_background_tasks(&mut self, sender: &ComponentSender<Self>) {
        if self.started {
            return;
        }
        self.started = true;

        if let Some(bytes) = self.icon_bytes.take() {
            sender.oneshot_command(async move {
                let icon = tokio::task::spawn_blocking(move || decode_texture(bytes).1)
                    .await
                    .ok()
                    .flatten();
                ContentDetailCmd::Icon(icon)
            });
        }
        if let Some(url) = self.icon_url.take() {
            let source = self.source.clone();
            let icons = self.icons.clone();
            sender.oneshot_command(async move {
                let icon = load_icon(&source, &icons, &url).await;
                ContentDetailCmd::Icon(icon)
            });
        }
        self.start_update_check(sender);
    }
}

#[relm4::component(pub(super))]
impl Component for ContentDetailDialog {
    type Init = ContentDetailInit;
    type Input = ContentDetailMsg;
    type Output = ContentDetailOut;
    type CommandOutput = ContentDetailCmd;

    view! {
        adw::Dialog {
            set_title: &model.dialog_title,
            set_content_width: 520,
            set_content_height: 480,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(ContentDetailMsg::Closed);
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

                                gtk::Box {
                                    set_size_request: (72, 72),
                                    set_halign: gtk::Align::Center,
                                    set_valign: gtk::Align::Start,
                                    set_margin_top: 8,

                                    adw::Clamp {
                                        set_maximum_size: 72,
                                        set_tightening_threshold: 72,
                                        set_halign: gtk::Align::Center,
                                        set_valign: gtk::Align::Center,
                                        #[watch]
                                        set_visible: model.texture.is_some(),

                                        gtk::Picture {
                                            set_content_fit: gtk::ContentFit::Contain,
                                            set_can_shrink: true,
                                            #[watch]
                                            set_paintable: model.texture.as_ref(),
                                        },
                                    },

                                    gtk::Image {
                                        set_icon_name: Some(model.icon_name),
                                        set_pixel_size: 48,
                                        set_halign: gtk::Align::Center,
                                        set_valign: gtk::Align::Center,
                                        add_css_class: "dim-label",
                                        #[watch]
                                        set_visible: model.texture.is_none(),
                                    },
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
                                set_visible: model.update_visible(),

                                adw::ActionRow {
                                    #[watch]
                                    set_title: model.update_title(),
                                    set_use_markup: false,
                                    #[watch]
                                    set_subtitle: &model.update_subtitle(),
                                    #[watch]
                                    set_activatable: model.update_activatable(),
                                    #[watch]
                                    set_sensitive: model.update_row_sensitive(),
                                    connect_activated[sender] => move |_| {
                                        sender.input(ContentDetailMsg::Upgrade);
                                    },
                                    add_suffix = &adw::Spinner {
                                        set_valign: gtk::Align::Center,
                                        #[watch]
                                        set_visible: model.update_checking(),
                                    },
                                    add_suffix = &gtk::Button {
                                        add_css_class: "suggested-action",
                                        set_label: "升级",
                                        set_valign: gtk::Align::Center,
                                        #[watch]
                                        set_visible: model.update_activatable(),
                                        #[watch]
                                        set_sensitive: model.upgrade_enabled,
                                        connect_clicked[sender] => move |_| {
                                            sender.input(ContentDetailMsg::Upgrade);
                                        },
                                    },
                                    add_suffix = &gtk::Button::with_label("重试") {
                                        add_css_class: "flat",
                                        set_valign: gtk::Align::Center,
                                        #[watch]
                                        set_visible: model.update_failed(),
                                        connect_clicked[sender] => move |_| {
                                            sender.input(ContentDetailMsg::RetryUpdate);
                                        },
                                    },
                                },
                            },

                            #[local_ref]
                            links_group -> adw::PreferencesGroup {
                                #[watch]
                                set_visible: model.has_links(),
                            },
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
            path: _,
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
            kind,
            reference,
            source,
            icons,
            providers,
            identified,
            can_upgrade,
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

        let mut link_rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::new())
            .detach();
        {
            let mut guard = link_rows.guard();
            for link in links {
                guard.push_back(link);
            }
        }

        let update_state = if can_upgrade && identified.is_some() {
            UpdateState::Checking
        } else {
            UpdateState::Hidden
        };
        let model = Self {
            dialog_title,
            title,
            version,
            description,
            filename_text,
            disabled,
            upgrade_enabled,
            delete_enabled,
            icon_name,
            texture: None,
            icon_bytes: icon,
            icon_url,
            links: link_rows,
            source,
            icons,
            providers,
            kind,
            reference,
            identified,
            can_upgrade,
            update_state,
            started: false,
        };
        let links_group = model.links.widget().clone();
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.delete_actions);

        let input = sender.input_sender().clone();
        glib::idle_add_local_once(move || {
            let _ = input.send(ContentDetailMsg::Shown);
            root.present(Some(&window));
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            ContentDetailMsg::Shown => self.start_background_tasks(&sender),
            ContentDetailMsg::Upgrade => {
                let UpdateState::Available(update) = &self.update_state else {
                    return;
                };
                if self.upgrade_enabled {
                    self.upgrade_enabled = false;
                    let cached_update = Some(update.clone());
                    let _ = sender.output(ContentDetailOut::Upgrade { cached_update });
                }
            }
            ContentDetailMsg::Delete => {
                if self.delete_enabled {
                    self.delete_enabled = false;
                    let _ = sender.output(ContentDetailOut::Delete);
                }
            }
            ContentDetailMsg::Close => {
                let _ = root.close();
            }
            ContentDetailMsg::Closed => {
                let _ = sender.output(ContentDetailOut::Closed);
            }
            ContentDetailMsg::SetUpgradeEnabled(enabled) => self.upgrade_enabled = enabled,
            ContentDetailMsg::SetDeleteEnabled(enabled) => self.delete_enabled = enabled,
            ContentDetailMsg::RetryUpdate => self.start_update_check(&sender),
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            ContentDetailCmd::Icon(icon) => {
                if icon.is_some() || self.texture.is_none() {
                    self.texture = icon;
                }
            }
            ContentDetailCmd::UpdateChecked(result) => {
                self.update_state = match result {
                    Ok(Some(update)) => UpdateState::Available(update),
                    Ok(None) => UpdateState::UpToDate,
                    Err(_) => UpdateState::Failed,
                };
            }
        }
    }
}

/// 详情里的一行平台项目页链接。
struct LinkRow {
    title: String,
    url: String,
}

#[relm4::factory]
impl FactoryComponent for LinkRow {
    type Init = PlatformLink;
    type Input = ();
    type Output = ();
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: false,
            set_title: &self.title,
            set_subtitle: &self.url,
            set_subtitle_lines: 1,
            set_activatable: true,
            add_suffix = &gtk::Image {
                set_icon_name: Some("adw-external-link-symbolic"),
            },
            connect_activated[url = self.url.clone()] => move |_| {
                open_uri(&url);
            },
        }
    }

    fn init_model(link: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        Self {
            title: format!("在 {} 查看", link.provider.display_name()),
            url: link.url,
        }
    }

    fn update(&mut self, _message: (), _sender: FactorySender<Self>) {}
}

fn open_uri(uri: &str) {
    let launcher = gtk::UriLauncher::new(uri);
    launcher.launch(
        relm4::main_adw_application().active_window().as_ref(),
        None::<&gtk::gio::Cancellable>,
        |_| {},
    );
}
