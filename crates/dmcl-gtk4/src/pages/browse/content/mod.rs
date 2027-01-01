//! 通用在线内容浏览组件：平台检索、筛选、结果列表、项目详情与版本选择。
//!
//! 组件不认识实例安装流程，只产出被选中的项目与版本；已安装标记由调用方通过
//! [`ContentBrowserInit::installed_context`] 提供，为 `None` 时不扫描实例内容目录。详情、版本
//! 浏览与搜索状态都留在本组件内，调用方只通过输入消息更新目录上下文或关闭详情。

mod detail;
mod search;
mod version_order;
pub(crate) mod versions;

use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::{
    ChangeContext, ContentType, LoaderTag, ProjectSummary, Providers, VersionSummary,
};
use dmcl_mirror::Source;

use crate::app::{PageToast, Shell};
use crate::widgets::content_list::{ContentList, ContentListInit, ContentListOut};
use crate::widgets::online_icon::IconCache;

use detail::{DetailDialog, DetailOut};
use search::{
    SearchCmd, SearchMsg, SearchState, dropdown_labels, enable_dropdown_search, string_list,
};

pub(crate) const CSS: &str = "\
.dmcl-content-loading-more { padding: 6px 12px; border-radius: 9999px; \
background-color: @card_bg_color; color: @card_fg_color; \
box-shadow: 0 1px 4px 0 rgba(0, 0, 0, 0.12); }\
.dmcl-content-filter-row { padding: 8px 0; }\
.dmcl-content-filter-cell { padding: 2px 10px; }\
.dmcl-content-filter-title { color: color-mix(in srgb, currentColor 62%, transparent); \
font-size: 0.9em; }\
.dmcl-channel-icon { min-width: 20px; min-height: 20px; padding: 2px; border: 2px solid currentColor; \
border-radius: 9999px; font-weight: 700; font-size: 0.72em; }\
.dmcl-channel-release { color: #2ec27e; }\
.dmcl-channel-beta { color: #e66100; }\
.dmcl-channel-alpha { color: #e01b24; }";

/// 内容浏览组件的构造参数。
pub(crate) struct ContentBrowserInit {
    pub(crate) shell: Rc<Shell>,
    pub(crate) window: gtk::Window,
    pub(crate) kind: ContentType,
    /// 初始检索条件；同时作为版本推荐与详情兼容性判断的默认值。
    pub(crate) game_version: Option<String>,
    /// 初始加载器检索条件；模组与整合包检索使用。
    pub(crate) loader: Option<dmcl_content::Loader>,
    pub(crate) source: Source,
    pub(crate) providers: Arc<Providers>,
    pub(crate) icons: IconCache,
    pub(crate) concurrency: usize,
    /// 实例内容扫描上下文；`None` 时不显示已安装标记。
    pub(crate) installed_context: Option<ChangeContext>,
}

#[derive(Debug)]
pub(crate) enum ContentBrowserMsg {
    /// 组件初始化完成后的首轮数据加载（不放在 init 里直接启动异步任务）。
    Started,
    Search(SearchMsg),
    CloseDetail,
    SetInstalledContext(Option<ChangeContext>),
    ContentDirChanged,
    Detail(DetailOut),
}

/// 浏览组件后台命令结果。
#[derive(Debug)]
pub(crate) enum ContentBrowserCmd {
    Search(SearchCmd),
}

#[derive(Debug)]
pub(crate) enum ContentBrowserOut {
    Chosen {
        summary: Box<ProjectSummary>,
        version: Box<VersionSummary>,
    },
}

pub(crate) struct ContentBrowser {
    shell: Rc<Shell>,
    page_toast: PageToast,
    window: gtk::Window,
    kind: ContentType,
    source: Source,
    providers: Arc<Providers>,
    icons: IconCache,
    installed_context: Option<ChangeContext>,

    // 检索条件。
    provider_ids: Vec<dmcl_content::ProviderId>,
    provider: dmcl_content::ProviderId,
    game_version_options: Vec<Option<String>>,
    game_version: Option<String>,
    categories: Vec<Option<dmcl_content::Category>>,
    category: Option<String>,
    loader_options: Vec<Option<LoaderTag>>,
    loader: Option<String>,
    sort_options: Vec<dmcl_content::SortTag>,
    sort: String,
    text: String,
    options_gen: u64,

    // 搜索结果与详情。
    search_gen: u64,
    search_state: SearchState,
    results: Vec<ProjectSummary>,
    total: Option<u64>,
    has_more: bool,
    loading_more: bool,
    list: Controller<ContentList>,
    detail_dialog: Option<Controller<DetailDialog>>,
}

pub(crate) fn content_icon_name(kind: ContentType) -> &'static str {
    match kind {
        ContentType::Mod => "application-x-addon-symbolic",
        ContentType::ResourcePack => "image-x-generic-symbolic",
        ContentType::ShaderPack => "applications-graphics-symbolic",
        ContentType::Modpack => "package-x-generic-symbolic",
    }
}

/// 游戏版本或（模组 / 整合包）加载器选了「全部」时，没有可用的兼容条件，不展示推荐区。
pub(super) fn allows_recommendations(
    kind: ContentType,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> bool {
    game_version.is_some() && (!kind.uses_loader() || loader.is_some())
}

impl ContentBrowser {
    fn close_detail_dialog(&mut self) {
        if let Some(dialog) = &self.detail_dialog {
            dialog.widget().close();
        }
    }
}

#[relm4::component(pub(crate))]
impl Component for ContentBrowser {
    type Init = ContentBrowserInit;
    type Input = ContentBrowserMsg;
    type Output = ContentBrowserOut;
    type CommandOutput = ContentBrowserCmd;

    view! {
        gtk::Overlay {
            gtk::ScrolledWindow {
                set_hscrollbar_policy: gtk::PolicyType::Never,
                set_vexpand: true,

                adw::Clamp {
                    set_maximum_size: 700,
                    set_tightening_threshold: 400,

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 12,
                        set_margin_top: 24,
                        // 底部为加载更多提示留出空间。
                        set_margin_bottom: 96,
                        set_margin_start: 24,
                        set_margin_end: 24,

                        gtk::ListBox {
                            add_css_class: "boxed-list",
                            set_selection_mode: gtk::SelectionMode::None,

                            gtk::ListBoxRow {
                                set_activatable: false,
                                set_selectable: false,

                                gtk::Box {
                                    add_css_class: "dmcl-content-filter-row",
                                    set_orientation: gtk::Orientation::Horizontal,
                                    set_homogeneous: true,

                                    gtk::Box {
                                        add_css_class: "dmcl-content-filter-cell",
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 10,
                                        set_hexpand: true,

                                        gtk::Label {
                                            set_label: "下载源",
                                            set_valign: gtk::Align::Center,
                                            add_css_class: "dmcl-content-filter-title",
                                        },

                                        #[name(provider_dropdown)]
                                        gtk::DropDown {
                                            set_hexpand: true,
                                            set_valign: gtk::Align::Center,
                                            #[track = "model.provider_labels() != dropdown_labels(&provider_dropdown)"]
                                            #[block_signal(provider_handler)]
                                            set_model: Some(&string_list(&model.provider_labels())),
                                            #[track = "model.provider_selected() != provider_dropdown.selected()"]
                                            #[block_signal(provider_handler)]
                                            set_selected: model.provider_selected(),
                                            connect_selected_notify[sender] => move |dropdown| {
                                                sender.input(ContentBrowserMsg::Search(SearchMsg::ProviderSelected(
                                                    dropdown.selected(),
                                                )));
                                            } @provider_handler,
                                        },
                                    },

                                    gtk::Box {
                                        add_css_class: "dmcl-content-filter-cell",
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 10,
                                        set_hexpand: true,

                                        gtk::Label {
                                            set_label: "游戏版本",
                                            set_valign: gtk::Align::Center,
                                            add_css_class: "dmcl-content-filter-title",
                                        },

                                        #[name(game_version_dropdown)]
                                        gtk::DropDown {
                                            set_hexpand: true,
                                            set_valign: gtk::Align::Center,
                                            #[track = "model.game_version_labels() != dropdown_labels(&game_version_dropdown)"]
                                            #[block_signal(game_version_handler)]
                                            set_model: Some(&string_list(&model.game_version_labels())),
                                            #[track = "model.game_version_selected() != game_version_dropdown.selected()"]
                                            #[block_signal(game_version_handler)]
                                            set_selected: model.game_version_selected(),
                                            connect_selected_notify[sender] => move |dropdown| {
                                                sender.input(ContentBrowserMsg::Search(SearchMsg::GameVersionSelected(
                                                    dropdown.selected(),
                                                )));
                                            } @game_version_handler,
                                        },
                                    },

                                    gtk::Box {
                                        add_css_class: "dmcl-content-filter-cell",
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 10,
                                        set_hexpand: true,

                                        gtk::Label {
                                            set_label: "类别",
                                            set_valign: gtk::Align::Center,
                                            add_css_class: "dmcl-content-filter-title",
                                        },

                                        #[name(category_dropdown)]
                                        gtk::DropDown {
                                            set_hexpand: true,
                                            set_valign: gtk::Align::Center,
                                            #[track = "model.category_labels() != dropdown_labels(&category_dropdown)"]
                                            #[block_signal(category_handler)]
                                            set_model: Some(&string_list(&model.category_labels())),
                                            #[track = "model.category_selected() != category_dropdown.selected()"]
                                            #[block_signal(category_handler)]
                                            set_selected: model.category_selected(),
                                            connect_selected_notify[sender] => move |dropdown| {
                                                sender.input(ContentBrowserMsg::Search(SearchMsg::CategorySelected(
                                                    dropdown.selected(),
                                                )));
                                            } @category_handler,
                                        },
                                    },

                                    gtk::Box {
                                        add_css_class: "dmcl-content-filter-cell",
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 10,
                                        set_hexpand: true,
                                        #[watch]
                                        set_visible: model.kind.uses_loader(),

                                        gtk::Label {
                                            set_label: "加载器",
                                            set_valign: gtk::Align::Center,
                                            add_css_class: "dmcl-content-filter-title",
                                        },

                                        #[name(loader_dropdown)]
                                        gtk::DropDown {
                                            set_hexpand: true,
                                            set_valign: gtk::Align::Center,
                                            #[track = "model.loader_labels() != dropdown_labels(&loader_dropdown)"]
                                            #[block_signal(loader_handler)]
                                            set_model: Some(&string_list(&model.loader_labels())),
                                            #[track = "model.loader_selected() != loader_dropdown.selected()"]
                                            #[block_signal(loader_handler)]
                                            set_selected: model.loader_selected(),
                                            connect_selected_notify[sender] => move |dropdown| {
                                                sender.input(ContentBrowserMsg::Search(SearchMsg::LoaderSelected(
                                                    dropdown.selected(),
                                                )));
                                            } @loader_handler,
                                        },
                                    },
                                },
                            },

                            gtk::ListBoxRow {
                                set_activatable: false,
                                set_selectable: false,

                                gtk::Box {
                                    add_css_class: "dmcl-content-filter-row",
                                    set_orientation: gtk::Orientation::Horizontal,

                                    gtk::Box {
                                        add_css_class: "dmcl-content-filter-cell",
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 10,

                                        gtk::Label {
                                            set_label: "排序",
                                            set_valign: gtk::Align::Center,
                                            add_css_class: "dmcl-content-filter-title",
                                        },

                                        #[name(sort_dropdown)]
                                        gtk::DropDown {
                                            set_hexpand: false,
                                            set_valign: gtk::Align::Center,
                                            #[track = "model.sort_labels() != dropdown_labels(&sort_dropdown)"]
                                            #[block_signal(sort_handler)]
                                            set_model: Some(&string_list(&model.sort_labels())),
                                            #[track = "model.sort_selected() != sort_dropdown.selected()"]
                                            #[block_signal(sort_handler)]
                                            set_selected: model.sort_selected(),
                                            connect_selected_notify[sender] => move |dropdown| {
                                                sender.input(ContentBrowserMsg::Search(SearchMsg::SortSelected(
                                                    dropdown.selected(),
                                                )));
                                            } @sort_handler,
                                        },
                                    },

                                    gtk::Box {
                                        add_css_class: "dmcl-content-filter-cell",
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 10,
                                        set_hexpand: true,

                                        gtk::Label {
                                            set_label: "名称",
                                            set_valign: gtk::Align::Center,
                                            add_css_class: "dmcl-content-filter-title",
                                        },

                                        gtk::Box {
                                            set_orientation: gtk::Orientation::Horizontal,
                                            set_spacing: 8,
                                            set_hexpand: true,

                                            gtk::SearchEntry {
                                                set_placeholder_text: Some("名称"),
                                                set_hexpand: true,
                                                connect_search_changed[sender] => move |entry| {
                                                    sender.input(ContentBrowserMsg::Search(SearchMsg::NameChanged(
                                                        entry.text().to_string(),
                                                    )));
                                                },
                                                connect_activate[sender] => move |_| {
                                                    sender.input(ContentBrowserMsg::Search(SearchMsg::Search));
                                                },
                                            },

                                            gtk::Button::with_label("搜索") {
                                                add_css_class: "suggested-action",
                                                set_valign: gtk::Align::Center,
                                                connect_clicked[sender] => move |_| {
                                                    sender.input(ContentBrowserMsg::Search(SearchMsg::Search));
                                                },
                                            },
                                        },
                                    },
                                },
                            },
                        },

                        gtk::Stack {
                            set_vexpand: true,

                            add_named[Some("loading")] = &gtk::Box {
                                set_orientation: gtk::Orientation::Horizontal,
                                set_spacing: 8,
                                set_halign: gtk::Align::Center,
                                set_valign: gtk::Align::Center,
                                set_height_request: 120,

                                adw::Spinner {
                                    set_valign: gtk::Align::Center,
                                },

                                gtk::Label {
                                    add_css_class: "dim-label",
                                    set_label: "正在搜索…",
                                },
                            },

                            add_named[Some("empty")] = &adw::StatusPage {
                                set_icon_name: Some("edit-find-symbolic"),
                                set_title: "没有找到内容",
                                set_description: Some("可以换个名称或放宽检索条件后再试。"),
                            },

                            add_named[Some("failed")] = &gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                set_spacing: 12,
                                set_halign: gtk::Align::Center,
                                set_valign: gtk::Align::Center,
                                set_margin_start: 24,
                                set_margin_end: 24,

                                gtk::Image {
                                    set_icon_name: Some("dialog-error-symbolic"),
                                    set_pixel_size: 48,
                                    add_css_class: "error",
                                },

                                gtk::Label {
                                    set_label: "搜索失败",
                                    add_css_class: "title-2",
                                },

                                gtk::Label {
                                    set_use_markup: false,
                                    #[watch]
                                    set_label: model.error_text(),
                                    set_wrap: true,
                                    set_justify: gtk::Justification::Center,
                                    set_max_width_chars: 56,
                                    add_css_class: "dim-label",
                                },

                                gtk::Button {
                                    set_label: "重试",
                                    set_halign: gtk::Align::Center,
                                    add_css_class: "pill",
                                    add_css_class: "suggested-action",
                                    connect_clicked[sender] => move |_| {
                                        sender.input(ContentBrowserMsg::Search(SearchMsg::Search));
                                    },
                                },
                            },

                            add_named[Some("list")] = &gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,

                                #[local_ref]
                                list_group -> adw::PreferencesGroup {
                                    #[watch]
                                    set_title: &model.results_title(),
                                },
                            },

                            #[watch]
                            set_visible_child_name: model.search_state.stack_page(),
                        },
                    },
                },
            },

            add_overlay = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 8,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::End,
                set_margin_bottom: 24,
                add_css_class: "dmcl-content-loading-more",
                #[watch]
                set_visible: model.loading_more,

                adw::Spinner {
                    set_valign: gtk::Align::Center,
                },

                gtk::Label {
                    add_css_class: "dim-label",
                    set_label: "正在加载更多…",
                },
            },

        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let ContentBrowserInit {
            shell,
            window,
            kind,
            game_version,
            loader,
            source,
            providers,
            icons,
            concurrency,
            installed_context,
        } = init;
        let page_toast = PageToast::new(&root_widget);
        let provider_ids = providers.ids();
        let provider = provider_ids[0];

        let mut game_version_options = vec![None];
        if let Some(version) = &game_version {
            game_version_options.push(Some(version.clone()));
        }

        let default_loader_tag = if kind.uses_loader() {
            loader.map(LoaderTag::from)
        } else {
            None
        };
        let loader = default_loader_tag.as_ref().map(|tag| tag.id.clone());
        let loader_options = if kind.uses_loader() {
            let mut options = vec![None];
            if let Some(tag) = default_loader_tag {
                options.push(Some(tag));
            }
            options
        } else {
            vec![None]
        };

        let list = ContentList::builder()
            .launch(ContentListInit {
                activatable: true,
                show_toggle: false,
                source: source.clone(),
                icons: Arc::clone(&icons),
                concurrency,
            })
            .forward(sender.input_sender(), |out| match out {
                ContentListOut::Activated(index) => {
                    ContentBrowserMsg::Search(SearchMsg::RowOpen(index))
                }
                ContentListOut::NearEnd => ContentBrowserMsg::Search(SearchMsg::LoadMore),
                ContentListOut::Action { .. } => {
                    ContentBrowserMsg::Search(SearchMsg::ListActionIgnored)
                }
            });

        let model = ContentBrowser {
            shell,
            page_toast,
            window,
            kind,
            source,
            providers,
            icons,
            installed_context,
            provider_ids,
            provider,
            game_version_options,
            game_version,
            categories: vec![None],
            category: None,
            loader_options,
            loader,
            sort_options: Vec::new(),
            sort: String::new(),
            text: String::new(),
            options_gen: 0,
            search_gen: 0,
            search_state: SearchState::Loading,
            results: Vec::new(),
            total: None,
            has_more: false,
            loading_more: false,
            list,
            detail_dialog: None,
        };

        let list_group = model.list.widget().clone();
        let widgets = view_output!();

        enable_dropdown_search(&widgets.game_version_dropdown);
        enable_dropdown_search(&widgets.category_dropdown);
        enable_dropdown_search(&widgets.loader_dropdown);

        // 游戏版本清单与筛选选项在首条消息里启动，避免 init 里直接跑异步任务。
        sender.input(ContentBrowserMsg::Started);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            ContentBrowserMsg::Started => {
                self.load_game_versions(&sender);
                self.load_provider_options(&sender);
            }
            ContentBrowserMsg::Search(message) => self.handle_search(message, sender),
            ContentBrowserMsg::CloseDetail => self.close_detail_dialog(),
            ContentBrowserMsg::SetInstalledContext(context) => self.installed_context = context,
            ContentBrowserMsg::ContentDirChanged => {
                if let Some(detail) = &self.detail_dialog {
                    let _ = detail.sender().send(detail::DetailMsg::ContentDirChanged);
                }
            }
            ContentBrowserMsg::Detail(out) => match out {
                DetailOut::Chosen { summary, version } => {
                    let _ = sender.output(ContentBrowserOut::Chosen { summary, version });
                }
                DetailOut::Closed => self.detail_dialog = None,
            },
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            ContentBrowserCmd::Search(message) => self.handle_search_cmd(message, sender),
        }
    }
}
