//! 内容更改确认里的版本选择对话框：可切换同 slug 的其它已注册平台。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{
    ContentType, InstalledFile, ProjectRef, ProjectSummary, Providers, VersionSummary,
};

use crate::gui::gtk4::dialog_content;
use crate::gui::gtk4::pages::download::content::versions::{
    VersionBrowser, VersionBrowserInit, VersionBrowserMsg, installed_matches_version,
};

pub(super) struct ChooserInit {
    pub(super) window: gtk::Window,
    pub(super) slug: String,
    pub(super) title: String,
    pub(super) kind: ContentType,
    pub(super) current_summary: ProjectSummary,
    pub(super) installed_files: Vec<InstalledFile>,
    pub(super) providers: Providers,
    pub(super) game_version: Option<String>,
    pub(super) loader: Option<String>,
}

#[derive(Debug)]
pub(crate) enum ChooserOut {
    Chosen {
        project: ProjectRef,
        version: Box<VersionSummary>,
    },
    Closed,
}

#[derive(Debug)]
pub(super) enum ChooserMsg {
    DiscoverPlatforms,
    PlatformsLoaded(Vec<ProjectSummary>),
    PlatformSelected(u32),
    Chosen(Box<VersionSummary>),
    Closed,
}

#[derive(Debug)]
pub(super) enum ChooserCmd {
    PlatformsLoaded(Vec<ProjectSummary>),
}

pub(super) struct VersionChooser {
    slug: String,
    title: String,
    kind: ContentType,
    platforms: Vec<ProjectSummary>,
    selected: u32,
    installed_files: Vec<InstalledFile>,
    providers: Providers,
    browser: Controller<VersionBrowser>,
}

impl VersionChooser {
    fn platform_labels(&self) -> Vec<String> {
        self.platforms
            .iter()
            .map(|project| project.project.provider.display_name().to_string())
            .collect()
    }
}

fn string_list(labels: &[String]) -> gtk::StringList {
    let values: Vec<&str> = labels.iter().map(String::as_str).collect();
    gtk::StringList::new(&values)
}

fn combo_labels(row: &adw::ComboRow) -> Vec<String> {
    let Some(model) = row.model() else {
        return Vec::new();
    };
    let Ok(list) = model.downcast::<gtk::StringList>() else {
        return Vec::new();
    };
    (0..list.n_items())
        .map(|index| {
            list.string(index)
                .map(|value| value.to_string())
                .unwrap_or_default()
        })
        .collect()
}

async fn discover_platforms(
    providers: Providers,
    kind: ContentType,
    slug: String,
    current: ProjectSummary,
) -> Vec<ProjectSummary> {
    let mut platforms = vec![current.clone()];
    let own_provider = current.project.provider;
    for provider in providers.ids() {
        if provider == own_provider {
            continue;
        }
        if let Ok(Some(found)) = providers.project_by_slug(provider, &slug, kind).await {
            platforms.push(found);
        }
    }
    platforms
}

#[relm4::component(pub(super))]
impl Component for VersionChooser {
    type Init = ChooserInit;
    type Input = ChooserMsg;
    type Output = ChooserOut;
    type CommandOutput = ChooserCmd;

    view! {
        adw::Dialog {
            set_title: &model.title,
            set_content_width: 640,
            set_content_height: 600,
            connect_closed[sender] => move |_| {
                sender.input(ChooserMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,

                    dialog_content(12) {
                        adw::PreferencesGroup {
                            #[name(platform_row)]
                            add = &adw::ComboRow {
                                set_title: "平台",
                                #[watch]
                                set_sensitive: model.platforms.len() > 1,
                                #[track = "model.platform_labels() != combo_labels(&platform_row)"]
                                #[block_signal(platform_handler)]
                                set_model: Some(&string_list(&model.platform_labels())),
                                #[track = "model.selected != platform_row.selected()"]
                                #[block_signal(platform_handler)]
                                set_selected: model.selected,
                                connect_selected_notify[sender] => move |row| {
                                    sender.input(ChooserMsg::PlatformSelected(row.selected()));
                                } @platform_handler,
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
        let ChooserInit {
            window,
            slug,
            title,
            kind,
            current_summary,
            installed_files,
            providers,
            game_version,
            loader,
        } = init;
        let browser = VersionBrowser::builder()
            .launch(VersionBrowserInit {
                providers: std::sync::Arc::new(providers.clone()),
                project: current_summary.project.clone(),
                game_version,
                loader,
                recommendations_enabled: false,
                restricted: true,
                installed_files: Some(installed_files.clone()),
            })
            .forward(sender.input_sender(), ChooserMsg::Chosen);
        let dialog_window = window;
        let model = Self {
            slug,
            title,
            kind,
            platforms: vec![current_summary],
            selected: 0,
            installed_files,
            providers,
            browser,
        };
        let browser_widget = model.browser.widget().clone();
        let widgets = view_output!();
        let input = sender.input_sender().clone();
        let dialog = root;
        glib::idle_add_local_once(move || {
            let _ = input.send(ChooserMsg::DiscoverPlatforms);
            dialog.present(Some(&dialog_window));
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            ChooserMsg::DiscoverPlatforms => {
                let providers = self.providers.clone();
                let kind = self.kind;
                let slug = self.slug.clone();
                let current = self.platforms[0].clone();
                sender.oneshot_command(async move {
                    ChooserCmd::PlatformsLoaded(
                        discover_platforms(providers, kind, slug, current).await,
                    )
                });
            }
            ChooserMsg::PlatformsLoaded(platforms) => {
                if platforms.len() > self.platforms.len() {
                    self.platforms = platforms;
                    if self.selected as usize >= self.platforms.len() {
                        self.selected = 0;
                    }
                }
            }
            ChooserMsg::PlatformSelected(index) => {
                if index as usize >= self.platforms.len() || index == self.selected {
                    return;
                }
                self.selected = index;
                let project = self.platforms[index as usize].project.clone();
                let _ = self
                    .browser
                    .sender()
                    .send(VersionBrowserMsg::SetProject(project));
            }
            ChooserMsg::Chosen(version) => {
                if !installed_matches_version(&self.installed_files, &version) {
                    let project = version.project.clone();
                    let _ = sender.output(ChooserOut::Chosen { project, version });
                }
                root.close();
            }
            ChooserMsg::Closed => {
                let _ = sender.output(ChooserOut::Closed);
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            ChooserCmd::PlatformsLoaded(platforms) => {
                let _ = sender
                    .input_sender()
                    .send(ChooserMsg::PlatformsLoaded(platforms));
            }
        }
    }
}
