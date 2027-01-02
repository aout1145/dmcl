//! 可复用的版本浏览区：推荐版本 + 按 Minecraft 版本折叠、展开时按需加载的列表。

use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{InstalledFile, ProjectRef, Providers, VersionFilter, VersionSummary};

use super::detail::{
    VersionSection, channel_icon_class, channel_letter, download_title_markup, is_downloadable,
    published_label,
};
use super::version_order::{recommend, sort_game_versions};

/// 推荐区只需要每个渠道的最新版，不必拉取项目全部历史版本。
const RECOMMENDATION_FETCH_LIMIT: u32 = 100;

pub(crate) struct VersionBrowserInit {
    pub(crate) providers: Arc<Providers>,
    pub(crate) project: ProjectRef,
    pub(crate) game_version: Option<String>,
    pub(crate) loader: Option<String>,
    pub(crate) recommendations_enabled: bool,
    /// 只列当前游戏版本 + 加载器兼容的版本，不按 Minecraft 版本分组。
    pub(crate) restricted: bool,
    /// 当前实例已安装文件的身份；`None` 表示仍在后台扫描，先不展示版本列表。
    pub(crate) installed_files: Option<Vec<InstalledFile>>,
}

/// 判断版本是否与当前实例已装文件是同一身份：同平台版本 id / 标签，或主文件 SHA-1 相同。
pub(crate) fn installed_matches_version(files: &[InstalledFile], version: &VersionSummary) -> bool {
    files.iter().any(|file| {
        if file.project == version.project
            && (file.version_id == version.id
                || file
                    .version_label
                    .as_deref()
                    .zip(version.version.as_deref())
                    .is_some_and(|(left, right)| {
                        !left.trim().is_empty() && left.trim().eq_ignore_ascii_case(right.trim())
                    }))
        {
            return true;
        }
        let Some(primary) = version.primary_file() else {
            return false;
        };
        let local = file.sha1.trim();
        let Some(remote) = primary
            .sha1
            .as_deref()
            .map(str::trim)
            .filter(|hash| !hash.is_empty())
        else {
            return false;
        };
        !local.is_empty() && local.eq_ignore_ascii_case(remote)
    })
}

#[derive(Debug)]
pub(crate) enum VersionBrowserMsg {
    Fetch,
    SetProject(ProjectRef),
    SetInstalledFiles(Vec<InstalledFile>),
    Chosen(Box<VersionSummary>),
}

#[derive(Debug)]
pub(crate) enum VersionBrowserCmd {
    Loaded {
        generation: u64,
        result: Result<Vec<String>, String>,
    },
    RecommendationsLoaded {
        generation: u64,
        result: Result<Vec<VersionSummary>, String>,
    },
    FilteredLoaded {
        generation: u64,
        result: Result<Vec<VersionSummary>, String>,
    },
}

#[derive(Debug)]
enum FetchState {
    Loading,
    Done,
    Failed(String),
}

impl FetchState {
    fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    fn error(&self) -> Option<&str> {
        match self {
            Self::Failed(err) => Some(err),
            Self::Loading | Self::Done => None,
        }
    }
}

pub(crate) struct VersionBrowser {
    providers: Arc<Providers>,
    project: ProjectRef,
    game_version: Option<String>,
    loader: Option<String>,
    recommendations_enabled: bool,
    restricted: bool,
    installed_files: Vec<InstalledFile>,
    installed_ready: bool,
    generation: u64,
    fetch_started: bool,
    versions: FetchState,
    recommendations: FetchState,
    recommendations_rows: FactoryVecDeque<RecommendationRow>,
    sections: FactoryVecDeque<VersionSection>,
}

impl VersionBrowser {
    fn has_content(&self) -> bool {
        !self.recommendations_rows.is_empty() || !self.sections.is_empty()
    }

    fn stack_page(&self) -> &'static str {
        if !self.installed_ready || self.versions.is_loading() || self.recommendations.is_loading()
        {
            "loading"
        } else if self.has_content() {
            "content"
        } else if self.versions.error().is_some() || self.recommendations.error().is_some() {
            "failed"
        } else {
            "empty"
        }
    }

    fn error_text(&self) -> Option<String> {
        match (self.versions.error(), self.recommendations.error()) {
            (Some(versions), Some(recommendations)) => {
                Some(format!("{versions}\n{recommendations}"))
            }
            (Some(versions), None) => Some(versions.to_string()),
            (None, Some(recommendations)) => Some(recommendations.to_string()),
            (None, None) => None,
        }
    }

    /// `AdwStatusPage` 的描述按 Pango 标记解析，错误文本必须先转义。
    fn error_markup(&self) -> Option<String> {
        self.error_text()
            .map(|text| glib::markup_escape_text(&text).to_string())
    }

    fn partial_error(&self) -> Option<String> {
        self.has_content().then(|| self.error_text()).flatten()
    }

    fn set_installed_files(&mut self, files: Vec<InstalledFile>) {
        self.installed_files = files;
        self.installed_ready = true;
        let updates: Vec<(usize, bool)> = {
            let guard = self.recommendations_rows.guard();
            guard
                .iter()
                .enumerate()
                .filter_map(|(index, row)| {
                    let installed = installed_matches_version(&self.installed_files, &row.version);
                    (row.installed != installed).then_some((index, installed))
                })
                .collect()
        };
        {
            let mut guard = self.recommendations_rows.guard();
            for (index, installed) in updates {
                guard[index].installed = installed;
            }
        }
        let files = self.installed_files.clone();
        for section in self.sections.guard().iter_mut() {
            section.set_installed_files(&files);
        }
    }
}

#[relm4::component(pub(crate))]
impl Component for VersionBrowser {
    type Init = VersionBrowserInit;
    type Input = VersionBrowserMsg;
    type Output = Box<VersionSummary>;
    type CommandOutput = VersionBrowserCmd;

    view! {
        gtk::Stack {
            set_vexpand: true,
            set_hexpand: true,
            // 内容页会在加载页仍在显示时填入分组，按隐藏页测量会撑高自身并带出滚动条。
            set_vhomogeneous: false,

            add_named[Some("loading")] = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 8,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,
                set_height_request: 160,

                adw::Spinner {
                    set_valign: gtk::Align::Center,
                },

                gtk::Label {
                    add_css_class: "dim-label",
                    set_label: "正在获取版本信息…",
                },
            },

            add_named[Some("failed")] = &adw::StatusPage {
                set_icon_name: Some("dialog-error-symbolic"),
                set_title: "获取详情失败",
                #[watch]
                set_description: model.error_markup().as_deref(),
            },

            add_named[Some("empty")] = &gtk::Label {
                set_label: "没有可用下载版本",
                add_css_class: "dim-label",
            },

            add_named[Some("content")] = &gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_spacing: 18,

                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    #[watch]
                    set_visible: !model.recommendations_rows.is_empty(),

                    #[local_ref]
                    recommendations_group -> adw::PreferencesGroup {},
                },

                gtk::Label {
                    set_xalign: 0.0,
                    set_wrap: true,
                    set_use_markup: false,
                    add_css_class: "caption",
                    add_css_class: "error",
                    #[watch]
                    set_visible: model.partial_error().is_some(),
                    #[watch]
                    set_label: &model.partial_error().unwrap_or_default(),
                },

                #[local_ref]
                sections_list -> gtk::ListBox {
                    add_css_class: "boxed-list",
                    set_selection_mode: gtk::SelectionMode::None,
                    #[watch]
                    set_visible: !model.sections.is_empty(),
                },
            },

            #[watch]
            set_visible_child_name: model.stack_page(),
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let VersionBrowserInit {
            providers,
            project,
            game_version,
            loader,
            recommendations_enabled,
            restricted,
            installed_files,
        } = init;
        let installed_ready = installed_files.is_some();
        let installed_files = installed_files.unwrap_or_default();
        let recommendations_group = adw::PreferencesGroup::builder()
            .title(if restricted { "兼容版本" } else { "推荐" })
            .build();
        let recommendations_rows = FactoryVecDeque::builder()
            .launch(recommendations_group.clone())
            .forward(sender.input_sender(), VersionBrowserMsg::Chosen);
        let sections = FactoryVecDeque::builder()
            .launch(gtk::ListBox::new())
            .forward(sender.input_sender(), VersionBrowserMsg::Chosen);
        let model = VersionBrowser {
            providers,
            project,
            game_version,
            loader,
            recommendations_enabled,
            restricted,
            installed_files,
            installed_ready,
            generation: 0,
            fetch_started: false,
            versions: FetchState::Loading,
            recommendations: if recommendations_enabled && !restricted {
                FetchState::Loading
            } else {
                FetchState::Done
            },
            recommendations_rows,
            sections,
        };
        let sections_list = model.sections.widget().clone();
        let widgets = view_output!();

        let input = sender.input_sender().clone();
        root.connect_map(move |_| {
            let _ = input.send(VersionBrowserMsg::Fetch);
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            VersionBrowserMsg::Fetch => {
                if self.fetch_started {
                    return;
                }
                self.fetch_started = true;
                self.versions = FetchState::Loading;
                self.recommendations = if self.recommendations_enabled && !self.restricted {
                    FetchState::Loading
                } else {
                    FetchState::Done
                };

                let providers = Arc::clone(&self.providers);
                if self.restricted {
                    let project = self.project.clone();
                    let game_version = self.game_version.clone();
                    let loader = self.loader.clone();
                    let generation = self.generation;
                    sender.oneshot_command(async move {
                        let result = providers
                            .version_summaries(
                                &project,
                                &VersionFilter {
                                    game_version,
                                    loader,
                                    channel: None,
                                    limit: u32::MAX,
                                },
                            )
                            .await
                            .map_err(|err| format!("{err:#}"));
                        VersionBrowserCmd::FilteredLoaded { generation, result }
                    });
                    return;
                }
                let providers = Arc::clone(&self.providers);
                let project = self.project.clone();
                let generation = self.generation;
                sender.oneshot_command(async move {
                    let result = providers
                        .game_versions(&project)
                        .await
                        .map_err(|err| format!("{err:#}"));
                    VersionBrowserCmd::Loaded { generation, result }
                });

                if !self.recommendations_enabled {
                    return;
                }
                let Some(game_version) = self.game_version.clone() else {
                    self.recommendations = FetchState::Done;
                    return;
                };
                let loader = self.loader.clone();
                let providers = Arc::clone(&self.providers);
                let project = self.project.clone();
                let generation = self.generation;
                sender.oneshot_command(async move {
                    let result = providers
                        .version_summaries(
                            &project,
                            &VersionFilter {
                                game_version: Some(game_version),
                                loader,
                                channel: None,
                                limit: RECOMMENDATION_FETCH_LIMIT,
                            },
                        )
                        .await
                        .map_err(|err| format!("{err:#}"));
                    VersionBrowserCmd::RecommendationsLoaded { generation, result }
                });
            }
            VersionBrowserMsg::SetProject(project) => {
                if self.project == project {
                    return;
                }
                self.project = project;
                self.generation = self.generation.wrapping_add(1);
                self.fetch_started = false;
                self.versions = FetchState::Loading;
                self.recommendations = if self.recommendations_enabled && !self.restricted {
                    FetchState::Loading
                } else {
                    FetchState::Done
                };
                self.sections.guard().clear();
                self.recommendations_rows.guard().clear();
                // 触发一次新的版本列表加载；状态已重置，等价于新项目首次映射。
                let _ = sender.input_sender().send(VersionBrowserMsg::Fetch);
            }
            VersionBrowserMsg::SetInstalledFiles(files) => {
                self.set_installed_files(files);
            }
            VersionBrowserMsg::Chosen(version) => {
                // 详情里已安装版本点击无反应；版本选择器仍交给上层关闭或提交。
                if self.restricted || !installed_matches_version(&self.installed_files, &version) {
                    let _ = sender.output(version);
                }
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
            VersionBrowserCmd::Loaded { generation, result } => {
                if generation != self.generation {
                    return;
                }
                match result {
                    Ok(versions) => {
                        self.versions = FetchState::Done;
                        let ordered = sort_game_versions(versions, self.game_version.as_deref());
                        let files = self.installed_files.clone();
                        let mut guard = self.sections.guard();
                        guard.clear();
                        for game_version in ordered {
                            guard.push_back((
                                game_version,
                                self.project.clone(),
                                Arc::clone(&self.providers),
                                files.clone(),
                            ));
                        }
                    }
                    Err(err) => {
                        self.versions = FetchState::Failed(err);
                        self.sections.guard().clear();
                    }
                }
            }
            VersionBrowserCmd::RecommendationsLoaded { generation, result } => {
                if generation != self.generation {
                    return;
                }
                match result {
                    Ok(versions) => {
                        self.recommendations = FetchState::Done;
                        let picked: Vec<VersionSummary> = recommend(
                            &versions,
                            self.game_version.as_deref(),
                            self.loader.as_deref(),
                        )
                        .into_iter()
                        .cloned()
                        .collect();
                        let installed_files = &self.installed_files;
                        let mut guard = self.recommendations_rows.guard();
                        guard.clear();
                        for version in picked {
                            let installed = installed_matches_version(installed_files, &version);
                            guard.push_back(RecommendationRowInit { version, installed });
                        }
                    }
                    Err(err) => {
                        self.recommendations = FetchState::Failed(err);
                        self.recommendations_rows.guard().clear();
                    }
                }
            }
            VersionBrowserCmd::FilteredLoaded { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.recommendations = FetchState::Done;
                match result {
                    Ok(mut versions) => {
                        versions.retain(|version| {
                            version
                                .is_compatible(self.game_version.as_deref(), self.loader.as_deref())
                        });
                        versions.sort_by(|left, right| {
                            right
                                .published
                                .cmp(&left.published)
                                .then_with(|| right.id.cmp(&left.id))
                        });
                        self.versions = FetchState::Done;
                        let installed_files = &self.installed_files;
                        let mut guard = self.recommendations_rows.guard();
                        guard.clear();
                        for version in versions {
                            let installed = installed_matches_version(installed_files, &version);
                            guard.push_back(RecommendationRowInit { version, installed });
                        }
                    }
                    Err(err) => {
                        self.versions = FetchState::Failed(err);
                        self.recommendations_rows.guard().clear();
                    }
                }
            }
        }
    }
}

struct RecommendationRowInit {
    version: VersionSummary,
    installed: bool,
}

struct RecommendationRow {
    version: VersionSummary,
    downloadable: bool,
    installed: bool,
}

#[derive(Debug)]
enum RecommendationRowMsg {
    Chosen,
}

#[relm4::factory(pub(super))]
impl FactoryComponent for RecommendationRow {
    type Init = RecommendationRowInit;
    type Input = RecommendationRowMsg;
    type Output = Box<VersionSummary>;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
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
                sender.input(RecommendationRowMsg::Chosen);
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        Self {
            downloadable: is_downloadable(&init.version),
            version: init.version,
            installed: init.installed,
        }
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            RecommendationRowMsg::Chosen => {
                let _ = sender.output(Box::new(self.version.clone()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use dmcl_content::{Channel, InstalledFile, PackageFile, ProviderId};

    fn version(
        provider: ProviderId,
        id: &str,
        label: Option<&str>,
        sha1: Option<&str>,
    ) -> VersionSummary {
        VersionSummary {
            project: ProjectRef::new(provider, "project"),
            id: id.to_string(),
            version: label.map(str::to_string),
            display_name: id.to_string(),
            channel: Channel::Release,
            published: time::OffsetDateTime::UNIX_EPOCH,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: vec![PackageFile {
                filename: "file.jar".to_string(),
                url: None,
                primary: true,
                size: 0,
                sha1: sha1.map(str::to_string),
                sha512: None,
            }],
        }
    }

    fn installed(
        provider: ProviderId,
        version_id: &str,
        label: Option<&str>,
        sha1: &str,
    ) -> InstalledFile {
        InstalledFile {
            project: ProjectRef::new(provider, "project"),
            path: PathBuf::from("file.jar"),
            disabled: false,
            sha1: sha1.to_string(),
            version_id: version_id.to_string(),
            version_label: label.map(str::to_string),
            published: None,
        }
    }

    #[test]
    fn installed_matches_version_by_provider_identity_or_file_hash() {
        let files = vec![installed(ProviderId::Modrinth, "v1", Some("1.0"), "aaa")];
        assert!(installed_matches_version(
            &files,
            &version(ProviderId::Modrinth, "v1", Some("1.0"), Some("bbb"))
        ));
        assert!(installed_matches_version(
            &files,
            &version(ProviderId::Modrinth, "v2", Some("1.0"), Some("bbb"))
        ));
        assert!(installed_matches_version(
            &files,
            &version(ProviderId::Modrinth, "v2", Some("2.0"), Some("AAA"))
        ));
        assert!(installed_matches_version(
            &files,
            &version(ProviderId::CurseForge, "v9", Some("9.0"), Some("aaa"))
        ));
        assert!(!installed_matches_version(
            &files,
            &version(ProviderId::Modrinth, "v2", Some("2.0"), Some("bbb"))
        ));
    }
}
