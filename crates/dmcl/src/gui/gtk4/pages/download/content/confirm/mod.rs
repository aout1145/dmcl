//! 添加下载项前的确认对话框：展示当前下载项与直接声明的依赖分组；与当前实例不兼容时
//! 显示警告，依赖只作为手动安装提示。

mod dependencies;

use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{ProjectSummary, ProjectVersion, Providers, Relation, VersionSummary};
use dmcl_mirror::Source;

use self::dependencies::{
    DependencyItem, DependencyRow, DependencyRowAction, DependencyRowInit, DependencyRowOut,
    LoadedDependencies, fetch_dependencies,
};
use super::detail::{
    channel_icon_class, channel_letter, download_title, download_title_markup, is_downloadable,
    published_label,
};
use crate::gui::gtk4::widgets::online_icon::IconCache;
use crate::gui::gtk4::{dialog_scroll_content, set_dialog_bottom_margins};

/// 确认对话框初始化参数。
pub(crate) struct ConfirmInit {
    pub(crate) window: gtk::Window,
    pub(crate) summary: ProjectSummary,
    pub(crate) version: VersionSummary,
    pub(crate) providers: Arc<Providers>,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
    pub(crate) instance_game_version: Option<String>,
    pub(crate) instance_loader: Option<String>,
    pub(crate) concurrency: usize,
}

/// 确认对话框发给详情对话框的消息。
#[derive(Debug)]
pub(crate) enum ConfirmOut {
    Add {
        version: Box<ProjectVersion>,
        optional: Vec<Relation>,
    },
    Closed,
}

#[derive(Debug)]
pub(crate) enum ConfirmMsg {
    Fetch,
    DependencyRow(DependencyRowOut),
    OpenItem,
    Add,
    Closed,
}

#[derive(Debug)]
pub(crate) enum ConfirmCmd {
    Loaded {
        result: Result<Box<LoadedDependencies>, String>,
    },
}

struct OptionalDependency {
    item: DependencyItem,
    relation: Relation,
    selected: bool,
}

fn open_uri(uri: &str) {
    let launcher = gtk::UriLauncher::new(uri);
    launcher.launch(
        relm4::main_adw_application().active_window().as_ref(),
        None::<&gtk::gio::Cancellable>,
        |_| {},
    );
}

#[derive(Debug)]
enum ConfirmState {
    Loading,
    Ready { full_version: ProjectVersion },
    Failed(String),
}

impl ConfirmState {
    fn ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    fn stack_page(&self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready { .. } => "content",
            Self::Failed(_) => "failed",
        }
    }

    fn error(&self) -> Option<&str> {
        match self {
            Self::Failed(err) => Some(err),
            Self::Loading | Self::Ready { .. } => None,
        }
    }

    fn error_markup(&self) -> Option<String> {
        self.error()
            .map(|text| glib::markup_escape_text(text).to_string())
    }
}

pub(crate) struct ConfirmDialog {
    summary: ProjectSummary,
    version_id: String,
    providers: Arc<Providers>,
    source: Source,
    icons: IconCache,
    concurrency: usize,
    dialog_title: String,
    required_title: String,
    item_title_markup: String,
    item_subtitle: String,
    item_url: Option<String>,
    icon_letter: &'static str,
    icon_class: &'static str,
    fetch_started: bool,
    incompatible_warning: Option<String>,
    state: ConfirmState,
    required_items: Vec<DependencyItem>,
    optional_items: Vec<OptionalDependency>,
    required: FactoryVecDeque<DependencyRow>,
    optional: FactoryVecDeque<DependencyRow>,
}

impl ConfirmDialog {
    fn sync_dependency_rows(&mut self) {
        {
            let mut guard = self.required.guard();
            guard.clear();
            for item in &self.required_items {
                guard.push_back(DependencyRowInit {
                    item: item.clone(),
                    action: None,
                    source: self.source.clone(),
                    icons: Arc::clone(&self.icons),
                });
            }
            for (index, optional) in self
                .optional_items
                .iter()
                .enumerate()
                .filter(|(_, optional)| optional.selected)
            {
                guard.push_back(DependencyRowInit {
                    item: optional.item.clone(),
                    action: Some(DependencyRowAction::Remove(index)),
                    source: self.source.clone(),
                    icons: Arc::clone(&self.icons),
                });
            }
        }
        {
            let mut guard = self.optional.guard();
            guard.clear();
            for (index, optional) in self
                .optional_items
                .iter()
                .enumerate()
                .filter(|(_, optional)| !optional.selected)
            {
                guard.push_back(DependencyRowInit {
                    item: optional.item.clone(),
                    action: Some(DependencyRowAction::Add(index)),
                    source: self.source.clone(),
                    icons: Arc::clone(&self.icons),
                });
            }
        }
    }
}

#[relm4::component(pub(crate))]
impl Component for ConfirmDialog {
    type Init = ConfirmInit;
    type Input = ConfirmMsg;
    type Output = ConfirmOut;
    type CommandOutput = ConfirmCmd;

    view! {
        adw::Dialog {
            set_title: &model.dialog_title,
            set_content_width: 580,
            set_content_height: 520,
            connect_closed[sender] => move |_| {
                sender.input(ConfirmMsg::Closed);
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

                            adw::PreferencesGroup {
                                #[watch]
                                set_visible: model.incompatible_warning.is_some(),

                                add = &adw::ActionRow {
                                    set_use_markup: false,
                                    set_title: model.incompatible_warning.as_deref().unwrap_or_default(),
                                    set_title_lines: 0,

                                    add_prefix = &gtk::Image {
                                        set_icon_name: Some("dialog-warning-symbolic"),
                                        set_valign: gtk::Align::Center,
                                        add_css_class: "warning",
                                    },
                                },
                            },

                            adw::PreferencesGroup {
                                add = &adw::ActionRow {
                                    set_use_markup: true,
                                    set_activatable: model.item_url.is_some(),
                                    set_title: &model.item_title_markup,
                                    set_title_lines: 1,
                                    set_subtitle: &model.item_subtitle,
                                    set_subtitle_lines: 1,

                                    add_prefix = &gtk::Label {
                                        set_label: model.icon_letter,
                                        set_halign: gtk::Align::Center,
                                        set_valign: gtk::Align::Center,
                                        set_size_request: (24, 24),
                                        add_css_class: "dmcl-channel-icon",
                                        add_css_class: model.icon_class,
                                    },

                                    connect_activated[sender] => move |_| {
                                        sender.input(ConfirmMsg::OpenItem);
                                    },
                                },
                            },

                            gtk::Stack {
                                add_named[Some("loading")] = &gtk::Box {
                                    set_orientation: gtk::Orientation::Horizontal,
                                    set_spacing: 8,
                                    set_halign: gtk::Align::Center,
                                    set_valign: gtk::Align::Center,
                                    set_height_request: 100,

                                    adw::Spinner {
                                        set_valign: gtk::Align::Center,
                                    },

                                    gtk::Label {
                                        add_css_class: "dim-label",
                                        set_label: "正在获取依赖信息…",
                                    },
                                },

                                add_named[Some("failed")] = &adw::StatusPage {
                                    set_icon_name: Some("dialog-error-symbolic"),
                                    set_title: "获取依赖信息失败",
                                    #[watch]
                                    set_description: model.state.error_markup().as_deref(),
                                },

                                add_named[Some("content")] = &gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    set_spacing: 18,

                                    gtk::Box {
                                        set_orientation: gtk::Orientation::Vertical,
                                        #[watch]
                                        set_visible: !model.required.is_empty(),

                                        #[local_ref]
                                        required_group -> adw::PreferencesGroup {
                                            set_title: &model.required_title,
                                        },
                                    },

                                    gtk::Box {
                                        set_orientation: gtk::Orientation::Vertical,
                                        #[watch]
                                        set_visible: !model.optional.is_empty(),

                                        #[local_ref]
                                        optional_group -> adw::PreferencesGroup {
                                            set_title: "可选",
                                        },
                                    },
                                },

                                #[watch]
                                set_visible_child_name: model.state.stack_page(),
                            },
                        },
                    },

                    #[name(add_actions)]
                    gtk::Box {
                        set_halign: gtk::Align::End,
                        set_margin_top: 6,

                        gtk::Button::with_label("添加") {
                            add_css_class: "suggested-action",
                            #[watch]
                            set_sensitive: model.state.ready(),
                            connect_clicked[sender] => move |_| {
                                sender.input(ConfirmMsg::Add);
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
        let ConfirmInit {
            window,
            summary,
            version,
            providers,
            source,
            icons,
            instance_game_version,
            instance_loader,
            concurrency,
        } = init;
        let incompatible_warning = (!version
            .is_compatible(instance_game_version.as_deref(), instance_loader.as_deref()))
        .then(|| {
            format!(
                "该{}与当前实例不兼容，自动依赖解析已禁用",
                super::content_kind_label(summary.kind)
            )
        });
        let incompatible = incompatible_warning.is_some();
        let downloadable = is_downloadable(&version);
        let dialog_title = format!("下载 {}", download_title(&version));
        let required_title = if incompatible {
            format!(
                "需要手动安装以下{}",
                super::content_kind_label(summary.kind)
            )
        } else {
            format!("以下{}会一并安装", super::content_kind_label(summary.kind))
        };
        let item_title_markup = download_title_markup(&version, downloadable);
        let item_subtitle = published_label(&version);
        let item_url = providers
            .version_page_url(&summary, &version)
            .or_else(|| (!summary.page_url.is_empty()).then(|| summary.page_url.clone()));
        let icon_letter = channel_letter(version.channel);
        let icon_class = channel_icon_class(version.channel);
        let version_id = version.id;
        let required = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::builder().build())
            .forward(sender.input_sender(), ConfirmMsg::DependencyRow);
        let optional = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::builder().build())
            .forward(sender.input_sender(), ConfirmMsg::DependencyRow);
        let model = ConfirmDialog {
            summary,
            version_id,
            providers,
            source,
            icons,
            concurrency,
            dialog_title,
            required_title,
            item_title_markup,
            item_subtitle,
            item_url,
            icon_letter,
            icon_class,
            fetch_started: false,
            incompatible_warning,
            state: ConfirmState::Loading,
            required_items: Vec::new(),
            optional_items: Vec::new(),
            required,
            optional,
        };
        let required_group = model.required.widget();
        let optional_group = model.optional.widget();
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.add_actions);

        let input = sender.input_sender().clone();
        root.connect_map(move |_| {
            let _ = input.send(ConfirmMsg::Fetch);
        });
        glib::idle_add_local_once(move || root.present(Some(&window)));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            ConfirmMsg::Fetch => {
                if self.fetch_started {
                    return;
                }
                self.fetch_started = true;
                let summary = self.summary.clone();
                let version_id = self.version_id.clone();
                let providers = Arc::clone(&self.providers);
                let concurrency = self.concurrency;
                sender.oneshot_command(async move {
                    let result = fetch_dependencies(&providers, &summary, &version_id, concurrency)
                        .await
                        .map(Box::new);
                    ConfirmCmd::Loaded { result }
                });
            }
            ConfirmMsg::DependencyRow(out) => match out {
                DependencyRowOut::Include(index) => {
                    if let Some(optional) = self.optional_items.get_mut(index)
                        && !optional.selected
                    {
                        optional.selected = true;
                        self.sync_dependency_rows();
                    }
                }
                DependencyRowOut::Exclude(index) => {
                    if let Some(optional) = self.optional_items.get_mut(index)
                        && optional.selected
                    {
                        optional.selected = false;
                        self.sync_dependency_rows();
                    }
                }
            },
            ConfirmMsg::OpenItem => {
                if let Some(url) = &self.item_url {
                    open_uri(url);
                }
            }
            ConfirmMsg::Add => {
                let ConfirmState::Ready { full_version } = &self.state else {
                    return;
                };
                let optional = self
                    .optional_items
                    .iter()
                    .filter(|optional| optional.selected)
                    .map(|optional| optional.relation.clone())
                    .collect();
                let _ = sender.output(ConfirmOut::Add {
                    version: Box::new(full_version.clone()),
                    optional,
                });
                root.close();
            }
            ConfirmMsg::Closed => {
                let _ = sender.output(ConfirmOut::Closed);
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            ConfirmCmd::Loaded { result } => match result {
                Ok(loaded) => {
                    let (version, required, optional) = *loaded;
                    self.state = ConfirmState::Ready {
                        full_version: version,
                    };
                    self.required_items = required;
                    self.optional_items = if self.incompatible_warning.is_some() {
                        Vec::new()
                    } else {
                        optional
                            .into_iter()
                            .map(|(item, relation)| OptionalDependency {
                                item,
                                relation,
                                selected: false,
                            })
                            .collect()
                    };
                    self.sync_dependency_rows();
                }
                Err(err) => {
                    self.state = ConfirmState::Failed(err);
                }
            },
        }
    }
}
