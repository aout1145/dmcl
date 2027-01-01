//! 项目详情对话框：项目信息、推荐下载项与按游戏版本分组的下载列表。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{
    ChangeContext, Channel, ContentType, CurrentState, InstalledFile, LoaderTag, ProjectRef,
    ProjectSummary, Providers, VersionFilter, VersionSummary,
};
use dmcl_mirror::Source;

use super::versions::{
    VersionBrowser, VersionBrowserInit, VersionBrowserMsg, installed_matches_version,
};
use crate::dialog_content;
use crate::widgets::remote_icon::{RemoteIcon, RemoteIconInit};

/// 详情对话框初始化参数。
pub(crate) struct DetailInit {
    pub(crate) window: gtk::Window,
    pub(crate) summary: ProjectSummary,
    pub(crate) providers: Arc<Providers>,
    /// 实例内容扫描上下文；`None` 时不显示已安装标记。
    pub(crate) scan: Option<ChangeContext>,
    pub(crate) source: Source,
    pub(crate) icons: crate::widgets::online_icon::IconCache,
    pub(crate) game_version: Option<String>,
    /// 检索时选择的加载器 id。
    pub(crate) loader: Option<String>,
    pub(crate) kind: ContentType,
}

/// 详情对话框发给页面的消息。
#[derive(Debug)]
pub(crate) enum DetailMsg {
    Closed,
    Chosen(Box<VersionSummary>),
    FitCategories,
    ContentDirChanged,
}

/// 详情对话框发给主下载页的回调。
#[derive(Debug)]
pub(crate) enum DetailOut {
    Chosen {
        summary: Box<ProjectSummary>,
        version: Box<VersionSummary>,
    },
    Closed,
}

#[derive(Debug)]
pub(crate) enum DetailCmd {
    InstalledLoaded {
        generation: u64,
        result: anyhow::Result<Vec<InstalledFile>>,
    },
}

pub(crate) struct DetailDialog {
    summary: ProjectSummary,
    provider_label: &'static str,
    icon: Controller<RemoteIcon>,
    browser: Controller<VersionBrowser>,
    scan_context: Option<ChangeContext>,
    installed_generation: u64,
    installed_applied: bool,
    installed_refreshing: bool,
}

#[relm4::component(pub(crate))]
impl Component for DetailDialog {
    type Init = DetailInit;
    type Input = DetailMsg;
    type Output = DetailOut;
    type CommandOutput = DetailCmd;

    view! {
        adw::Dialog {
            set_title: "项目详情",
            set_content_width: 760,
            set_content_height: 720,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(DetailMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    pack_end = &gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 6,
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_visible: model.installed_refreshing,

                        adw::Spinner {
                            set_valign: gtk::Align::Center,
                        },

                        gtk::Label {
                            set_label: "正在刷新已安装状态…",
                            add_css_class: "dim-label",
                            add_css_class: "caption",
                            set_valign: gtk::Align::Center,
                        },
                    },
                },

                #[wrap(Some)]
                set_content = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,

                    dialog_content(18) {
                        gtk::Box {
                            set_orientation: gtk::Orientation::Horizontal,
                            set_spacing: 16,

                            #[local_ref]
                            icon_widget -> gtk::Box {
                                set_valign: gtk::Align::Start,
                            },

                            gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                set_spacing: 6,
                                set_hexpand: true,
                                set_valign: gtk::Align::Start,

                                #[name(title_row)]
                                gtk::Box {
                                    set_orientation: gtk::Orientation::Horizontal,
                                    set_spacing: 10,

                                    gtk::Box {
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 10,
                                        set_hexpand: true,

                                        #[name(title_label)]
                                        gtk::Label {
                                            set_xalign: 0.0,
                                            set_valign: gtk::Align::Baseline,
                                            set_wrap: false,
                                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                                            set_tooltip_text: Some(&model.summary.name),
                                            add_css_class: "title-1",
                                            set_label: &model.summary.name,
                                        },

                                        #[name(categories_label)]
                                        gtk::Label {
                                            set_xalign: 0.0,
                                            set_valign: gtk::Align::Baseline,
                                            set_wrap: false,
                                            set_hexpand: true,
                                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                                            set_use_markup: false,
                                            add_css_class: "dim-label",
                                            set_visible: false,
                                        },
                                    },

                                    #[name(link_button)]
                                    gtk::LinkButton {
                                        set_label: model.provider_label,
                                        set_uri: &model.summary.page_url,
                                        set_valign: gtk::Align::Start,
                                        set_visible: !model.summary.page_url.is_empty(),
                                    },
                                },

                                gtk::Label {
                                    set_xalign: 0.0,
                                    set_wrap: true,
                                    set_use_markup: false,
                                    set_visible: !model.summary.description.is_empty(),
                                    set_label: &model.summary.description,
                                },
                            },
                        },

                        #[local_ref]
                        browser_widget -> gtk::Stack {},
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
        let DetailInit {
            window,
            summary,
            providers,
            scan,
            source,
            icons,
            game_version,
            loader,
            kind,
        } = init;

        let initial_context = scan.clone();
        let installed_files = if scan.is_some() {
            None
        } else {
            Some(Vec::new())
        };
        let scan_context = scan;
        let slug = summary.slug.clone();
        let recommendations_enabled =
            super::allows_recommendations(kind, game_version.as_deref(), loader.as_deref());
        let browser = VersionBrowser::builder()
            .launch(VersionBrowserInit {
                providers: Arc::clone(&providers),
                project: summary.project.clone(),
                game_version,
                loader,
                recommendations_enabled,
                restricted: false,
                installed_files,
            })
            .forward(sender.input_sender(), DetailMsg::Chosen);
        let provider_label = summary.project.provider.display_name();
        let icon = RemoteIcon::builder()
            .launch(RemoteIconInit {
                container_size: 72,
                icon_size: 72,
                fallback_icon: super::content_icon_name(kind),
                fallback_pixel_size: 48,
                source,
                icons: Arc::clone(&icons),
                url: summary.icon_url.clone(),
            })
            .detach();
        let model = DetailDialog {
            summary,
            provider_label,
            icon,
            browser,
            scan_context,
            installed_generation: 1,
            installed_applied: false,
            installed_refreshing: false,
        };
        let icon_widget = model.icon.widget().clone();
        let browser_widget = model.browser.widget().clone();
        let widgets = view_output!();

        let fit_title_row = widgets.title_row.clone();
        let surface_watched = Rc::new(Cell::new(false));
        let input = sender.input_sender().clone();
        root.connect_map(move |_| {
            if !surface_watched.replace(true)
                && let Some(surface) = fit_title_row.native().and_then(|native| native.surface())
            {
                let width_input = input.clone();
                surface.connect_width_notify(move |_| {
                    let _ = width_input.send(DetailMsg::FitCategories);
                });
            }
            let idle_input = input.clone();
            glib::idle_add_local_once(move || {
                let _ = idle_input.send(DetailMsg::FitCategories);
            });
        });
        root.present(Some(&window));
        if let Some(context) = initial_context {
            sender.oneshot_command(async move {
                let result = scan_installed_files(&context, &slug).await;
                DetailCmd::InstalledLoaded {
                    generation: 1,
                    result,
                }
            });
        }

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            DetailMsg::Closed => {
                let _ = sender.output(DetailOut::Closed);
            }
            DetailMsg::Chosen(version) => {
                let _ = sender.output(DetailOut::Chosen {
                    summary: Box::new(self.summary.clone()),
                    version,
                });
            }
            // 空消息只用来触发下一次 view 刷新，让 post_view 重新测量分类文字。
            DetailMsg::FitCategories => {}
            DetailMsg::ContentDirChanged => {
                let Some(context) = self.scan_context.clone() else {
                    return;
                };
                self.installed_generation = self.installed_generation.wrapping_add(1);
                self.installed_refreshing = true;
                let generation = self.installed_generation;
                let slug = self.summary.slug.clone();
                sender.oneshot_command(async move {
                    let result = scan_installed_files(&context, &slug).await;
                    DetailCmd::InstalledLoaded { generation, result }
                });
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
            DetailCmd::InstalledLoaded { generation, result } => {
                let Some(outcome) = resolve_installed_scan(
                    self.installed_generation,
                    generation,
                    self.installed_applied,
                    result,
                ) else {
                    return;
                };
                self.installed_refreshing = false;
                let InstalledScanOutcome::Apply(files) = outcome else {
                    return;
                };
                self.installed_applied = true;
                let _ = self
                    .browser
                    .sender()
                    .send(VersionBrowserMsg::SetInstalledFiles(files));
            }
        }
    }

    /// 分类文字需要按标题行实际宽度做 Pango 测量后截断，`view!` 无法表达。
    fn post_view() {
        let text = fit_categories_text(
            &model.summary,
            &widgets.title_row,
            &widgets.title_label,
            &widgets.categories_label,
            &widgets.link_button,
        );
        let label = text.as_deref().unwrap_or("");
        if widgets.categories_label.text().as_str() != label {
            widgets.categories_label.set_label(label);
        }
        let visible = text.is_some();
        if widgets.categories_label.is_visible() != visible {
            widgets.categories_label.set_visible(visible);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum InstalledScanOutcome {
    Apply(Vec<InstalledFile>),
    Keep,
}

fn resolve_installed_scan(
    expected_generation: u64,
    incoming_generation: u64,
    already_applied: bool,
    result: anyhow::Result<Vec<InstalledFile>>,
) -> Option<InstalledScanOutcome> {
    if expected_generation != incoming_generation {
        return None;
    }
    match result {
        Ok(files) => Some(InstalledScanOutcome::Apply(files)),
        // 首次加载失败也要结束加载页；后续刷新失败保留已有标记。
        Err(_) if !already_applied => Some(InstalledScanOutcome::Apply(Vec::new())),
        Err(_) => Some(InstalledScanOutcome::Keep),
    }
}

async fn scan_installed_files(
    context: &ChangeContext,
    slug: &str,
) -> anyhow::Result<Vec<InstalledFile>> {
    let current = CurrentState::scan(context).await?;
    Ok(current
        .projects
        .get(slug)
        .map(|installed| installed.files.clone())
        .unwrap_or_default())
}

fn fit_categories_text(
    summary: &ProjectSummary,
    title_row: &gtk::Box,
    title_label: &gtk::Label,
    categories_label: &gtk::Label,
    link_button: &gtk::LinkButton,
) -> Option<String> {
    let names: Vec<&str> = summary
        .categories
        .iter()
        .map(|category| category.name.as_str())
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return None;
    }
    let full = names.join(" / ");
    let row_width = title_row.width();
    if row_width <= 0 {
        return Some(full);
    }
    let link_width = if link_button.is_visible() {
        link_button.measure(gtk::Orientation::Horizontal, -1).1
    } else {
        0
    };
    let title_width = title_label.measure(gtk::Orientation::Horizontal, -1).1;
    let spacing = title_row.spacing() * 2;
    let budget = row_width - link_width - spacing - title_width;
    if budget <= 0 {
        return None;
    }

    let mut text = String::new();
    for (index, name) in names.iter().enumerate() {
        let candidate = if index == 0 {
            name.to_string()
        } else {
            format!(" / {name}")
        };
        let next = if text.is_empty() {
            candidate
        } else {
            format!("{text}{candidate}")
        };
        let width = categories_label
            .create_pango_layout(Some(&next))
            .pixel_size()
            .0;
        if width > budget {
            if index == 0 && names.len() > 1 {
                let collapsed = format!("{next} /...");
                let collapsed_width = categories_label
                    .create_pango_layout(Some(&collapsed))
                    .pixel_size()
                    .0;
                return (collapsed_width <= budget).then_some(collapsed);
            }
            if index > 0 {
                let collapsed = format!("{text} /...");
                let collapsed_width = categories_label
                    .create_pango_layout(Some(&collapsed))
                    .pixel_size()
                    .0;
                return (collapsed_width <= budget).then_some(collapsed);
            }
            return None;
        }
        text = next;
    }
    Some(text)
}

pub(super) fn channel_label(channel: Channel) -> &'static str {
    match channel {
        Channel::Release => "正式版",
        Channel::Beta | Channel::Alpha => "测试版",
    }
}

fn loaders_label(loaders: &[LoaderTag]) -> String {
    if loaders.is_empty() {
        "—".to_string()
    } else {
        loaders
            .iter()
            .map(|loader| loader.name.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

fn version_suffix(version: &VersionSummary, downloadable: bool) -> String {
    let mut parts = vec![channel_label(version.channel).to_string()];
    if !version.loaders.is_empty() {
        parts.push(loaders_label(&version.loaders));
    }
    if !downloadable {
        parts.push("没有可用下载地址".to_string());
    }
    parts.join(" · ")
}

pub(super) fn channel_letter(channel: Channel) -> &'static str {
    match channel {
        Channel::Release => "R",
        Channel::Beta => "B",
        Channel::Alpha => "A",
    }
}

pub(super) fn channel_icon_class(channel: Channel) -> &'static str {
    match channel {
        Channel::Release => "dmcl-channel-release",
        Channel::Beta => "dmcl-channel-beta",
        Channel::Alpha => "dmcl-channel-alpha",
    }
}

pub(super) fn download_title(version: &VersionSummary) -> String {
    if !version.display_name.trim().is_empty() {
        return version.display_name.clone();
    }
    version
        .primary_file()
        .map(|file| file.filename.clone())
        .unwrap_or_else(|| version.version.clone().unwrap_or_default())
}

pub(super) fn download_title_markup(version: &VersionSummary, downloadable: bool) -> String {
    let title = glib::markup_escape_text(&download_title(version));
    let suffix = glib::markup_escape_text(&version_suffix(version, downloadable));
    format!("{title} <span size=\"small\" alpha=\"60%\">{suffix}</span>")
}

pub(super) fn published_label(version: &VersionSummary) -> String {
    let published = version.published;
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        published.year(),
        u8::from(published.month()),
        published.day(),
        published.hour(),
        published.minute(),
        published.second()
    )
}

pub(super) fn is_downloadable(version: &VersionSummary) -> bool {
    version
        .primary_file()
        .and_then(|file| file.url.as_deref())
        .is_some()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use dmcl_content::{ProjectRef, ProviderId};

    #[test]
    fn channel_labels_are_localized() {
        assert_eq!(channel_label(Channel::Release), "正式版");
        assert_eq!(channel_label(Channel::Beta), "测试版");
        assert_eq!(channel_label(Channel::Alpha), "测试版");
    }

    #[test]
    fn published_label_includes_seconds() {
        let timestamp = time::OffsetDateTime::from_unix_timestamp(1_700_000_123).unwrap();
        let version = VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "p"),
            id: "v".to_string(),
            version: Some("1.0".to_string()),
            display_name: "Example 1.0".to_string(),
            channel: Channel::Release,
            published: timestamp,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: Vec::new(),
        };
        assert_eq!(published_label(&version), "2023-11-14 22:15:23");
    }

    fn installed_file(version_id: &str) -> InstalledFile {
        InstalledFile {
            project: ProjectRef::new(ProviderId::Modrinth, "p"),
            path: PathBuf::from("p.jar"),
            disabled: false,
            sha1: "abc".to_string(),
            version_id: version_id.to_string(),
            version_label: Some(version_id.to_string()),
            published: None,
        }
    }

    #[test]
    fn installed_scan_ignores_stale_generations_and_keeps_markers_on_refresh_error() {
        let file = installed_file("v1");
        assert_eq!(
            resolve_installed_scan(2, 1, false, Ok(vec![file.clone()])),
            None
        );
        assert_eq!(
            resolve_installed_scan(2, 2, false, Ok(vec![file.clone()])),
            Some(InstalledScanOutcome::Apply(vec![file]))
        );
        assert_eq!(
            resolve_installed_scan(2, 2, false, Err(anyhow::anyhow!("扫描失败"))),
            Some(InstalledScanOutcome::Apply(Vec::new()))
        );
        assert_eq!(
            resolve_installed_scan(2, 2, true, Err(anyhow::anyhow!("扫描失败"))),
            Some(InstalledScanOutcome::Keep)
        );
    }
}

/// 按游戏版本分组的可折叠下载列表小节；展开时才加载该游戏版本的具体版本。
#[derive(Debug)]
enum SectionState {
    Idle,
    Loading,
    Loaded,
    Empty,
    Failed(String),
}

impl SectionState {
    fn status_text(&self) -> String {
        match self {
            Self::Idle | Self::Loading | Self::Loaded => String::new(),
            Self::Empty => "没有可用版本".to_string(),
            Self::Failed(err) => format!("加载失败：{err}"),
        }
    }
}

#[derive(Debug)]
pub(crate) enum SectionMsg {
    Expanded,
    Chosen(Box<VersionSummary>),
}

#[derive(Debug)]
pub(crate) enum SectionCmd {
    Loaded(Result<Vec<VersionSummary>, String>),
}

pub(crate) struct VersionSection {
    title: String,
    project: ProjectRef,
    providers: Arc<Providers>,
    installed_files: Vec<InstalledFile>,
    state: SectionState,
    loading: Option<FactoryVecDeque<SectionLoadingRow>>,
    rows: Option<FactoryVecDeque<SectionVersionRow>>,
}

impl VersionSection {
    fn set_loading(&mut self, loading: bool) {
        let Some(factory) = &mut self.loading else {
            return;
        };
        let mut guard = factory.guard();
        guard.clear();
        if loading {
            guard.push_back(());
        }
    }

    pub(super) fn set_installed_files(&mut self, files: &[InstalledFile]) {
        self.installed_files = files.to_vec();
        let Some(rows) = &mut self.rows else {
            return;
        };
        let mut guard = rows.guard();
        let updates: Vec<(usize, bool)> = guard
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let installed = installed_matches_version(&self.installed_files, &row.version);
                (row.installed != installed).then_some((index, installed))
            })
            .collect();
        for (index, installed) in updates {
            guard[index].installed = installed;
        }
    }
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for VersionSection {
    type Init = (String, ProjectRef, Arc<Providers>, Vec<InstalledFile>);
    type Input = SectionMsg;
    type Output = Box<VersionSummary>;
    type CommandOutput = SectionCmd;
    type ParentWidget = gtk::ListBox;
    type Index = DynamicIndex;

    view! {
        adw::ExpanderRow {
            set_title: &self.title,
            set_use_markup: false,
            set_show_enable_switch: false,
            set_expanded: false,
            #[watch]
            set_subtitle: &self.state.status_text(),
            connect_expanded_notify[sender] => move |row| {
                if row.is_expanded() {
                    sender.input(SectionMsg::Expanded);
                }
            },
        }
    }

    fn init_model(
        (title, project, providers, installed_files): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        Self {
            title,
            project,
            providers,
            installed_files,
            state: SectionState::Idle,
            loading: None,
            rows: None,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        root: Self::Root,
        _returned_widget: &gtk::ListBoxRow,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let loading = FactoryVecDeque::builder().launch(root.clone()).detach();
        self.loading = Some(loading);
        let rows = FactoryVecDeque::builder()
            .launch(root.clone())
            .forward(sender.input_sender(), SectionMsg::Chosen);
        self.rows = Some(rows);
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            SectionMsg::Expanded => {
                if matches!(
                    self.state,
                    SectionState::Loading | SectionState::Loaded | SectionState::Empty
                ) {
                    return;
                }
                self.state = SectionState::Loading;
                self.set_loading(true);
                let providers = Arc::clone(&self.providers);
                let project = self.project.clone();
                let game_version = self.title.clone();
                sender.oneshot_command(async move {
                    let result = providers
                        .version_summaries(
                            &project,
                            &VersionFilter {
                                game_version: Some(game_version),
                                loader: None,
                                channel: None,
                                limit: u32::MAX,
                            },
                        )
                        .await
                        .map_err(|err| format!("{err:#}"));
                    SectionCmd::Loaded(result)
                });
            }
            SectionMsg::Chosen(version) => {
                let _ = sender.output(version);
            }
        }
    }

    fn update_cmd(&mut self, message: Self::CommandOutput, _sender: FactorySender<Self>) {
        match message {
            SectionCmd::Loaded(Ok(mut versions)) => {
                self.set_loading(false);
                versions
                    .sort_by(|a, b| b.published.cmp(&a.published).then_with(|| b.id.cmp(&a.id)));
                self.state = if versions.is_empty() {
                    SectionState::Empty
                } else {
                    SectionState::Loaded
                };
                if let Some(rows) = &mut self.rows {
                    let mut guard = rows.guard();
                    guard.clear();
                    for version in versions {
                        let installed = installed_matches_version(&self.installed_files, &version);
                        guard.push_back((version, installed));
                    }
                }
            }
            SectionCmd::Loaded(Err(err)) => {
                self.set_loading(false);
                self.state = SectionState::Failed(err);
                if let Some(rows) = &mut self.rows {
                    rows.guard().clear();
                }
            }
        }
    }
}

/// 展开区里的加载占位行：作为独立工厂行增删，加载完成后整行移除，
/// 避免隐藏 `add_row` 子控件后留下空的包装行。
struct SectionLoadingRow;

#[relm4::factory(pub(crate))]
impl FactoryComponent for SectionLoadingRow {
    type Init = ();
    type Input = ();
    type Output = ();
    type CommandOutput = ();
    type ParentWidget = adw::ExpanderRow;
    type Index = DynamicIndex;

    view! {
        // 直接使用 GtkListBoxRow 作为根：AdwExpanderRow 的 remove 会把它传给
        // GtkListBox，而自动包装的非行子控件无法被这样移除。
        gtk::ListBoxRow {
            set_activatable: false,
            set_selectable: false,

            #[wrap(Some)]
            set_child = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 8,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,
                set_margin_top: 12,
                set_margin_bottom: 12,

                adw::Spinner {
                    set_valign: gtk::Align::Center,
                },

                gtk::Label {
                    set_label: "载入版本列表…",
                    add_css_class: "dim-label",
                },
            },
        }
    }

    fn init_model(_init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        Self
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &<Self::ParentWidget as relm4::factory::FactoryView>::ReturnedWidget,
        _sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();
        widgets
    }
}

#[derive(Debug)]
pub(crate) enum SectionVersionRowMsg {
    Chosen,
}

/// 下载版本行（分组列表内使用）：点击上报所选版本。
pub(super) struct SectionVersionRow {
    version: VersionSummary,
    downloadable: bool,
    installed: bool,
}

#[relm4::factory(pub(super))]
impl FactoryComponent for SectionVersionRow {
    type Init = (VersionSummary, bool);
    type Input = SectionVersionRowMsg;
    type Output = Box<VersionSummary>;
    type CommandOutput = ();
    type ParentWidget = adw::ExpanderRow;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: true,
            set_activatable: self.downloadable,
            set_focusable: self.downloadable,
            set_sensitive: self.downloadable,
            set_title: &download_title_markup(&self.version, self.downloadable),
            set_title_lines: 1,
            set_subtitle: &published_label(&self.version),
            set_subtitle_lines: 1,

            add_prefix = &gtk::Label {
                set_label: channel_letter(self.version.channel),
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,
                set_width_request: 24,
                set_height_request: 24,
                add_css_class: "dmcl-channel-icon",
                add_css_class: channel_icon_class(self.version.channel),
            },

            add_suffix = &gtk::Label {
                set_label: "已安装",
                add_css_class: "dmcl-content-badge",
                add_css_class: "dim-label",
                set_valign: gtk::Align::Center,
                #[watch]
                set_visible: self.installed,
            },

            connect_activated[sender] => move |_| {
                sender.input(SectionVersionRowMsg::Chosen);
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let (version, installed) = init;
        Self {
            downloadable: is_downloadable(&version),
            version,
            installed,
        }
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            SectionVersionRowMsg::Chosen => {
                if !self.installed {
                    let _ = sender.output(Box::new(self.version.clone()));
                }
            }
        }
    }
}
