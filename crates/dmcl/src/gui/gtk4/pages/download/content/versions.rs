//! 可复用的版本浏览区：推荐版本 + 按 Minecraft 版本折叠、展开时按需加载的列表。

use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{ProjectRef, Providers, VersionFilter, VersionSummary};

use super::detail::{VersionSection, download_row};
use super::resolve::{recommend, sort_game_versions};

/// 推荐区只需要每个渠道的最新版，不必拉取项目全部历史版本。
const RECOMMENDATION_FETCH_LIMIT: u32 = 100;

pub(crate) struct VersionBrowserInit {
    pub(crate) providers: Arc<Providers>,
    pub(crate) project: ProjectRef,
    pub(crate) game_version: Option<String>,
    pub(crate) loader: Option<String>,
    pub(crate) recommendations_enabled: bool,
}

#[derive(Debug)]
pub(crate) enum VersionBrowserMsg {
    Fetch,
    Loaded(Result<Vec<String>, String>),
    RecommendationsLoaded(Result<Vec<VersionSummary>, String>),
    Chosen(Box<VersionSummary>),
}

pub(crate) struct VersionBrowser {
    providers: Arc<Providers>,
    project: ProjectRef,
    game_version: Option<String>,
    loader: Option<String>,
    recommendations_enabled: bool,
    versions_loading: bool,
    recommendations_loading: bool,
    fetch_started: bool,
    versions_error: Option<String>,
    recommendations_error: Option<String>,
    recommendations_group: adw::PreferencesGroup,
    recommendation_rows: Vec<adw::ActionRow>,
    sections: FactoryVecDeque<VersionSection>,
}

impl VersionBrowser {
    fn has_content(&self) -> bool {
        !self.recommendation_rows.is_empty() || !self.sections.is_empty()
    }

    fn stack_page(&self) -> &'static str {
        if self.versions_loading || self.recommendations_loading {
            "loading"
        } else if self.has_content() {
            "content"
        } else if self.versions_error.is_some() || self.recommendations_error.is_some() {
            "failed"
        } else {
            "empty"
        }
    }

    fn error_text(&self) -> Option<String> {
        match (&self.versions_error, &self.recommendations_error) {
            (Some(versions), Some(recommendations)) => {
                Some(format!("{versions}\n{recommendations}"))
            }
            (Some(versions), None) => Some(versions.clone()),
            (None, Some(recommendations)) => Some(recommendations.clone()),
            (None, None) => None,
        }
    }

    fn partial_error(&self) -> Option<String> {
        self.has_content().then(|| self.error_text()).flatten()
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for VersionBrowser {
    type Init = VersionBrowserInit;
    type Input = VersionBrowserMsg;
    type Output = Box<VersionSummary>;

    view! {
        gtk::Stack {
            set_vexpand: true,
            set_hexpand: true,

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
                set_description: model.error_text().as_deref(),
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
                    set_visible: !model.recommendation_rows.is_empty(),

                    #[local_ref]
                    recommendations_group -> adw::PreferencesGroup {},
                },

                gtk::Label {
                    set_xalign: 0.0,
                    set_wrap: true,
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
        } = init;
        let recommendations_group = adw::PreferencesGroup::builder().title("推荐").build();
        let sections = FactoryVecDeque::builder()
            .launch(gtk::ListBox::new())
            .forward(sender.input_sender(), VersionBrowserMsg::Chosen);
        let model = VersionBrowser {
            providers,
            project,
            game_version,
            loader,
            recommendations_enabled,
            versions_loading: true,
            recommendations_loading: false,
            fetch_started: false,
            versions_error: None,
            recommendations_error: None,
            recommendations_group,
            recommendation_rows: Vec::new(),
            sections,
        };
        let recommendations_group = model.recommendations_group.clone();
        let sections_list = model.sections.widget();
        let widgets = view_output!();

        root.connect_map(move |_| {
            let _ = sender.input_sender().send(VersionBrowserMsg::Fetch);
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            VersionBrowserMsg::Fetch => {
                if self.fetch_started {
                    return;
                }
                self.fetch_started = true;
                self.versions_loading = true;
                self.recommendations_loading = self.recommendations_enabled;
                self.versions_error = None;
                self.recommendations_error = None;

                let providers = Arc::clone(&self.providers);
                let project = self.project.clone();
                let sender_versions = sender.clone();
                relm4::spawn(async move {
                    let result = match providers.get(project.provider) {
                        Some(provider) => provider
                            .game_versions(&project.id)
                            .await
                            .map_err(|err| format!("{err:#}")),
                        None => Err("未注册该下载源".to_string()),
                    };
                    let _ = sender_versions
                        .input_sender()
                        .send(VersionBrowserMsg::Loaded(result));
                });

                if self.recommendations_enabled {
                    let Some(game_version) = self.game_version.clone() else {
                        return;
                    };
                    let loader = self.loader.clone();
                    let providers = Arc::clone(&self.providers);
                    let project = self.project.clone();
                    relm4::spawn(async move {
                        let result = match providers.get(project.provider) {
                            Some(provider) => provider
                                .versions(
                                    &project.id,
                                    &VersionFilter {
                                        game_version: Some(game_version),
                                        loader,
                                        channel: None,
                                        limit: RECOMMENDATION_FETCH_LIMIT,
                                    },
                                )
                                .await
                                .map_err(|err| format!("{err:#}")),
                            None => Err("未注册该下载源".to_string()),
                        };
                        let _ = sender
                            .input_sender()
                            .send(VersionBrowserMsg::RecommendationsLoaded(result));
                    });
                }
            }
            VersionBrowserMsg::Loaded(result) => {
                self.versions_loading = false;
                match result {
                    Ok(versions) => {
                        self.versions_error = None;
                        let ordered = sort_game_versions(versions, self.game_version.as_deref());
                        let mut guard = self.sections.guard();
                        guard.clear();
                        for game_version in ordered {
                            guard.push_back((
                                game_version,
                                self.project.clone(),
                                Arc::clone(&self.providers),
                            ));
                        }
                    }
                    Err(err) => {
                        self.versions_error = Some(glib::markup_escape_text(&err).to_string());
                        self.sections.guard().clear();
                    }
                }
            }
            VersionBrowserMsg::RecommendationsLoaded(result) => {
                self.recommendations_loading = false;
                match result {
                    Ok(versions) => {
                        self.recommendations_error = None;
                        let picked = recommend(
                            &versions,
                            self.game_version.as_deref(),
                            self.loader.as_deref(),
                        );
                        for row in self.recommendation_rows.drain(..) {
                            self.recommendations_group.remove(&row);
                        }
                        let input = sender.input_sender().clone();
                        for version in picked {
                            let input = input.clone();
                            let row = download_row(version.clone(), move |version| {
                                let _ = input.send(VersionBrowserMsg::Chosen(Box::new(version)));
                            });
                            self.recommendations_group.add(&row);
                            self.recommendation_rows.push(row);
                        }
                    }
                    Err(err) => {
                        self.recommendations_error =
                            Some(glib::markup_escape_text(&err).to_string());
                    }
                }
            }
            VersionBrowserMsg::Chosen(version) => {
                let _ = sender.output(version);
            }
        }
    }
}
