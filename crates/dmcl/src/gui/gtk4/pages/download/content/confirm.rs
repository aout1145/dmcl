//! 添加下载项前的确认对话框：展示当前下载项与直接声明的依赖分组；与当前实例不兼容时
//! 显示警告，依赖只作为手动安装提示。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::{
    ProjectRef, ProjectSummary, ProjectVersion, Providers, Relation, RelationKind, VersionSummary,
    is_compatible,
};
use dmcl_mirror::Source;

use super::detail::{
    channel_icon_class, channel_letter, download_title, download_title_markup, is_downloadable,
    published_label,
};
use crate::gui::gtk4::widgets::online_icon::{IconCache, OnlineIcon, spawn_icon_load};
use crate::gui::gtk4::{DIALOG_HORIZONTAL_PADDING, DIALOG_VERTICAL_PADDING};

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

type LoadedDependencies = (
    ProjectVersion,
    Vec<DependencyItem>,
    Vec<(DependencyItem, Relation)>,
);

#[derive(Debug)]
pub(crate) enum ConfirmMsg {
    Fetch,
    Loaded {
        result: Result<Box<LoadedDependencies>, String>,
    },
    DependencyRow(DependencyRowOut),
    OpenItem,
    Add,
    Closed,
}

/// 一条依赖项的展示数据。
#[derive(Debug, Clone)]
pub(crate) struct DependencyItem {
    name: String,
    version: Option<String>,
    icon_url: Option<String>,
    icon_name: &'static str,
    url: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum DependencyRowAction {
    Add(usize),
    Remove(usize),
}

/// 依赖项行的操作回调。
#[derive(Debug)]
pub(crate) enum DependencyRowOut {
    Include(usize),
    Exclude(usize),
}

pub(crate) struct DependencyRowInit {
    item: DependencyItem,
    action: Option<DependencyRowAction>,
    source: Source,
    icons: IconCache,
}

#[derive(Debug)]
pub(crate) enum DependencyRowMsg {
    Icon(Option<gtk::gdk::Texture>),
}

/// 一条依赖项行。
pub(crate) struct DependencyRow {
    name: String,
    version: Option<String>,
    url: Option<String>,
    icon_url: Option<String>,
    icon: OnlineIcon,
    source: Source,
    icons: IconCache,
    action: Option<DependencyRowAction>,
}

impl DependencyRow {
    fn action_icon_name(&self) -> &'static str {
        match self.action {
            Some(DependencyRowAction::Add(_)) => "list-add-symbolic",
            Some(DependencyRowAction::Remove(_)) => "list-remove-symbolic",
            None => "",
        }
    }

    fn action_tooltip(&self) -> &'static str {
        match self.action {
            Some(DependencyRowAction::Add(_)) => "一并安装",
            Some(DependencyRowAction::Remove(_)) => "恢复为可选",
            None => "",
        }
    }
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for DependencyRow {
    type Init = DependencyRowInit;
    type Input = DependencyRowMsg;
    type Output = DependencyRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: false,
            set_activatable: self.url.is_some(),
            set_title: &self.name,
            set_subtitle: self.version.as_deref().unwrap_or_default(),
            set_subtitle_lines: 1,

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                icon_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Button {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                set_icon_name: self.action_icon_name(),
                set_tooltip_text: Some(self.action_tooltip()),
                set_visible: self.action.is_some(),
                connect_clicked[sender, action] => move |_| {
                    match action {
                        Some(DependencyRowAction::Add(index)) => {
                            let _ = sender.output(DependencyRowOut::Include(index));
                        }
                        Some(DependencyRowAction::Remove(index)) => {
                            let _ = sender.output(DependencyRowOut::Exclude(index));
                        }
                        None => {}
                    }
                },
            },

            connect_activated[url] => move |_| {
                if let Some(url) = &url {
                    open_uri(url);
                }
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let icon = OnlineIcon::new(32, 32, init.item.icon_name, 24);
        Self {
            name: init.item.name,
            version: init.item.version,
            url: init.item.url,
            icon_url: init.item.icon_url,
            icon,
            source: init.source,
            icons: init.icons,
            action: init.action,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let icon_widget = self.icon.widget().clone();
        let url = self.url.clone();
        let action = self.action;
        if let Some(icon_url) = self.icon_url.clone() {
            let sender = sender.clone();
            spawn_icon_load(
                self.source.clone(),
                Arc::clone(&self.icons),
                icon_url,
                move |icon| {
                    let _ = sender.input_sender().send(DependencyRowMsg::Icon(icon));
                },
            );
        }
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            DependencyRowMsg::Icon(icon) => self.icon.set_icon(icon.as_ref()),
        }
    }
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

pub(crate) struct ConfirmDialog {
    dialog: adw::Dialog,
    summary: ProjectSummary,
    version: VersionSummary,
    full_version: Option<ProjectVersion>,
    providers: Arc<Providers>,
    source: Source,
    icons: IconCache,
    dialog_title: String,
    required_title: String,
    item_title_markup: String,
    item_subtitle: String,
    item_url: Option<String>,
    icon_letter: &'static str,
    icon_class: &'static str,
    loading: bool,
    fetch_started: bool,
    incompatible_warning: Option<String>,
    error: Option<String>,
    required_items: Vec<DependencyItem>,
    optional_items: Vec<OptionalDependency>,
    required: FactoryVecDeque<DependencyRow>,
    optional: FactoryVecDeque<DependencyRow>,
}

impl ConfirmDialog {
    fn stack_page(&self) -> &'static str {
        if self.loading {
            "loading"
        } else if self.error.is_some() {
            "failed"
        } else {
            "content"
        }
    }

    fn ready(&self) -> bool {
        !self.loading && self.error.is_none() && self.full_version.is_some()
    }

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
impl SimpleComponent for ConfirmDialog {
    type Init = ConfirmInit;
    type Input = ConfirmMsg;
    type Output = ConfirmOut;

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

                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 18,
                            set_margin_top: DIALOG_VERTICAL_PADDING,
                            set_margin_bottom: DIALOG_VERTICAL_PADDING,
                            set_margin_start: DIALOG_HORIZONTAL_PADDING,
                            set_margin_end: DIALOG_HORIZONTAL_PADDING,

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
                                    set_description: model.error.as_deref(),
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
                                set_visible_child_name: model.stack_page(),
                            },
                        },
                    },

                    gtk::Box {
                        set_halign: gtk::Align::End,
                        set_margin_top: 6,
                        set_margin_bottom: DIALOG_VERTICAL_PADDING,
                        set_margin_end: DIALOG_HORIZONTAL_PADDING,

                        gtk::Button::with_label("添加") {
                            add_css_class: "suggested-action",
                            #[watch]
                            set_sensitive: model.ready(),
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
        } = init;
        let incompatible_warning = (!is_compatible(
            &version,
            instance_game_version.as_deref(),
            instance_loader.as_deref(),
        ))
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
            .get(summary.project.provider)
            .and_then(|provider| provider.version_page_url(&summary, &version))
            .or_else(|| (!summary.page_url.is_empty()).then(|| summary.page_url.clone()));
        let icon_letter = channel_letter(version.channel);
        let icon_class = channel_icon_class(version.channel);
        let required = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::builder().build())
            .forward(sender.input_sender(), ConfirmMsg::DependencyRow);
        let optional = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::builder().build())
            .forward(sender.input_sender(), ConfirmMsg::DependencyRow);
        let model = ConfirmDialog {
            dialog: root.clone(),
            summary,
            version,
            full_version: None,
            providers,
            source,
            icons,
            dialog_title,
            required_title,
            item_title_markup,
            item_subtitle,
            item_url,
            icon_letter,
            icon_class,
            loading: true,
            fetch_started: false,
            incompatible_warning,
            error: None,
            required_items: Vec::new(),
            optional_items: Vec::new(),
            required,
            optional,
        };
        let required_group = model.required.widget();
        let optional_group = model.optional.widget();
        let widgets = view_output!();

        model.dialog.connect_map(move |_| {
            let _ = sender.input_sender().send(ConfirmMsg::Fetch);
        });
        model.dialog.present(Some(&window));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ConfirmMsg::Fetch => {
                if self.fetch_started {
                    return;
                }
                self.fetch_started = true;
                let summary = self.summary.clone();
                let version_id = self.version.id.clone();
                let providers = Arc::clone(&self.providers);
                relm4::spawn(async move {
                    let result = fetch_dependencies(&providers, &summary, &version_id)
                        .await
                        .map(Box::new);
                    let _ = sender.input_sender().send(ConfirmMsg::Loaded { result });
                });
            }
            ConfirmMsg::Loaded { result } => {
                self.loading = false;
                match result {
                    Ok(loaded) => {
                        let (version, required, optional) = *loaded;
                        self.error = None;
                        self.version = version.summary.clone();
                        self.full_version = Some(version);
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
                        self.error = Some(err);
                    }
                }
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
                if !self.ready() {
                    return;
                }
                let Some(version) = self.full_version.clone() else {
                    return;
                };
                let optional = self
                    .optional_items
                    .iter()
                    .filter(|optional| optional.selected)
                    .map(|optional| optional.relation.clone())
                    .collect();
                let _ = sender.output(ConfirmOut::Add {
                    version: Box::new(version),
                    optional,
                });
                self.dialog.close();
            }
            ConfirmMsg::Closed => {
                let _ = sender.output(ConfirmOut::Closed);
            }
        }
    }
}

async fn fetch_dependencies(
    providers: &Providers,
    summary: &ProjectSummary,
    version_id: &str,
) -> Result<LoadedDependencies, String> {
    let provider = providers
        .get(summary.project.provider)
        .ok_or_else(|| "未注册该下载源".to_string())?;
    let version = provider
        .version(&summary.project.id, version_id)
        .await
        .map_err(|err| format!("获取版本信息失败：{err:#}"))?;
    let refs: Vec<ProjectRef> = version
        .relations
        .iter()
        .filter(|relation| {
            matches!(
                relation.kind,
                RelationKind::Required | RelationKind::Optional
            )
        })
        .map(|relation| relation.project.clone())
        .collect();
    let projects = providers.projects(&refs).await;
    let mut seen = HashSet::new();

    let required = dependency_items(
        &version.relations,
        RelationKind::Required,
        &projects,
        providers,
        summary.kind,
        &mut seen,
    )
    .await
    .into_iter()
    .map(|(item, _)| item)
    .collect();
    let optional = dependency_items(
        &version.relations,
        RelationKind::Optional,
        &projects,
        providers,
        summary.kind,
        &mut seen,
    )
    .await;
    Ok((version, required, optional))
}

async fn dependency_items(
    relations: &[Relation],
    kind: RelationKind,
    projects: &HashMap<ProjectRef, ProjectSummary>,
    providers: &Providers,
    content_kind: dmcl_content::ContentType,
    seen: &mut HashSet<ProjectRef>,
) -> Vec<(DependencyItem, Relation)> {
    let mut items = Vec::new();
    for relation in relations.iter().filter(|relation| relation.kind == kind) {
        if !seen.insert(relation.project.clone()) {
            continue;
        }
        let summary = projects.get(&relation.project);
        let name = summary
            .map(|project| project.name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| relation.project.id.clone());
        let icon_url = summary.and_then(|project| project.icon_url.clone());
        let mut version_name = None;
        let mut url = summary
            .map(|project| project.page_url.clone())
            .filter(|url| !url.is_empty());
        if let Some(pinned) = relation.version.as_deref() {
            let provider = providers.get(relation.project.provider);
            let pinned_version = match provider {
                Some(provider) => provider.version(&relation.project.id, pinned).await.ok(),
                None => None,
            };
            match pinned_version {
                Some(version) => {
                    let label = if version.display_name.trim().is_empty() {
                        version.version.clone().unwrap_or_default()
                    } else {
                        version.display_name.clone()
                    };
                    if !label.trim().is_empty() {
                        version_name = Some(label);
                    }
                    if let (Some(provider), Some(summary)) = (provider, summary)
                        && let Some(page) = provider.version_page_url(summary, &version.summary)
                    {
                        url = Some(page);
                    }
                }
                None => version_name = Some(pinned.to_string()),
            }
        }
        items.push((
            DependencyItem {
                name,
                version: version_name,
                icon_url,
                icon_name: super::content_icon_name(content_kind),
                url,
            },
            relation.clone(),
        ));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_label_includes_seconds() {
        let timestamp = time::OffsetDateTime::from_unix_timestamp(1_700_000_123).unwrap();
        let version = VersionSummary {
            project: ProjectRef::new(dmcl_content::ProviderId::Modrinth, "p"),
            id: "v".to_string(),
            version: Some("1.0".to_string()),
            display_name: "Example 1.0".to_string(),
            channel: dmcl_content::Channel::Release,
            published: timestamp,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: Vec::new(),
        };
        assert_eq!(published_label(&version), "2023-11-14 22:15:23");
    }
}
