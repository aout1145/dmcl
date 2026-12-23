//! 通用内容下载页：在线搜索项目、查看详情并解析依赖加入待下载列表。
//!
//! 页面按内容类型与目标安装目录构造；游戏版本、加载器由调用方传入实例值，用户可在顶部
//! 检索选项里修改检索条件，但依赖解析与实例兼容性始终按传入值判断。详情对话框只取版本
//! 列表做展示和选择，点击下载项时再单独取完整版本；需要确认模式的依赖解析在打开待下载
//! 列表时进行，下载任务与实例级锁串行。

mod confirm;
mod detail;
mod download;
mod icon;
mod pending;
mod resolve;
mod search;
mod versions;

pub(crate) use download::event_changes_content;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::{
    Category, ContentType, Loader, LoaderTag, ProjectSummary, ProviderId, Providers,
    ResolvedContent, SortTag,
};
use dmcl_game::VersionRef;
use dmcl_mirror::Source;

use crate::config::ContentDownloadMode;
use crate::gui::gtk4::app::page_host::{Page, PageInit, TabTitle};
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::settings::effective_game_dir;
use crate::gui::gtk4::widgets::content_list::{ContentList, ContentListInit, ContentListOut};
use crate::gui::gtk4::widgets::online_icon::{IconCache, icon_cache};

use detail::DetailDialog;
pub(crate) use download::DownloadMsg;
use download::{ActiveParse, DownloadCmd, PendingDialogHandle, PendingSelection, WatchHandle};
pub(crate) use resolve::{download_item, download_task};
use search::{
    SearchCmd, SearchMsg, SearchState, dropdown_labels, enable_dropdown_search, string_list,
};

pub(crate) const CSS: &str = "\
.dmcl-content-download-fab { min-width: 48px; min-height: 48px; border-radius: 9999px; \
box-shadow: 0 2px 8px 0 rgba(0, 0, 0, 0.24); }\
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

/// 内容下载页的构造参数。
pub(crate) struct ContentDownloadArgs {
    /// 所属实例（根目录路径 + 实例名）；安装目录和实例锁都由它计算。
    pub reference: VersionRef,
    pub kind: ContentType,
    /// 实例的游戏版本；作为默认检索条件，并固定用于依赖解析与兼容性判断。
    pub game_version: Option<String>,
    /// 实例的加载器；仅模组页使用，作为默认检索条件并固定用于依赖解析与兼容性判断。
    pub loader: Option<Loader>,
    /// 内容下载方式：打开页面时由首选项确定，之后不随首选项变化。
    pub mode: ContentDownloadMode,
}

pub(crate) struct ContentDownloadPage {
    shell: Rc<Shell>,
    config: ConfigRef,
    page_toast: PageToast,
    window: gtk::Window,
    tab: TabTitle,
    reference: VersionRef,
    install_dir: PathBuf,
    kind: ContentType,
    /// 实例的目标游戏版本与加载器；依赖解析和兼容性判断固定使用。
    instance_game_version: Option<String>,
    instance_loader: Option<String>,
    source: Source,
    providers: Arc<Providers>,
    provider_ids: Vec<ProviderId>,

    // 检索条件。
    provider: ProviderId,
    game_version_options: Vec<Option<String>>,
    game_version: Option<String>,
    categories: Vec<Option<Category>>,
    category: Option<String>,
    loader_options: Vec<Option<LoaderTag>>,
    loader: Option<String>,
    sort_options: Vec<SortTag>,
    sort: String,
    text: String,
    options_gen: u64,

    // 搜索结果。
    search_gen: u64,
    search_state: SearchState,
    results: Vec<ProjectSummary>,
    total: Option<u64>,
    has_more: bool,
    loading_more: bool,
    list: Controller<ContentList>,
    icons: IconCache,

    // 详情 / 待下载列表。
    detail_dialog: Option<Controller<DetailDialog>>,
    pending_dialog: Option<PendingDialogHandle>,
    /// 解析后的待下载列表。
    pending: Vec<ResolvedContent>,
    /// 已选中但尚未解析依赖的根项目。
    unresolved: Vec<PendingSelection>,
    mode: ContentDownloadMode,
    /// 进行中的依赖解析；只在待下载窗口打开时运行，关窗会取消。
    active_parse: Option<ActiveParse>,
    watch: Option<WatchHandle>,
    /// 待下载窗口与解析任务共用的代次来源。
    next_token: u64,
}

/// 内容下载页发给根组件的状态变化。
#[derive(Debug)]
pub(crate) enum ContentDownloadOut {
    /// 关闭前是否需要确认；由待下载列表与在途解析派生。
    PendingDirty(bool),
}

#[derive(Debug)]
pub(crate) enum ContentMsg {
    /// 页面初始化完成后的首轮数据加载（不放在 init 里直接启动异步任务）。
    Started,
    Search(SearchMsg),
    Download(DownloadMsg),
}

/// 页面后台命令结果。
#[derive(Debug)]
pub(crate) enum ContentCmd {
    Search(SearchCmd),
    Download(DownloadCmd),
}

#[relm4::component(pub(crate))]
impl Component for ContentDownloadPage {
    type Init = PageInit<(Rc<Shell>, adw::ApplicationWindow, ContentDownloadArgs)>;
    type Input = ContentMsg;
    type Output = ContentDownloadOut;
    type CommandOutput = ContentCmd;

    view! {
        gtk::Overlay {
            gtk::ScrolledWindow {
                set_hscrollbar_policy: gtk::PolicyType::Never,
                set_vexpand: true,

                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 12,
                    set_margin_top: 24,
                    set_margin_bottom: 96,
                    set_margin_start: 32,
                    set_margin_end: 32,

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
                                            sender.input(ContentMsg::Search(SearchMsg::ProviderSelected(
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
                                            sender.input(ContentMsg::Search(SearchMsg::GameVersionSelected(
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
                                            sender.input(ContentMsg::Search(SearchMsg::CategorySelected(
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
                                    set_visible: model.kind == ContentType::Mod,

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
                                            sender.input(ContentMsg::Search(SearchMsg::LoaderSelected(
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
                                            sender.input(ContentMsg::Search(SearchMsg::SortSelected(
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

                                        #[name(name_entry)]
                                        gtk::SearchEntry {
                                            set_placeholder_text: Some("名称"),
                                            set_hexpand: true,
                                            #[track = "model.text != name_entry.text().as_str()"]
                                            #[block_signal(name_handler)]
                                            set_text: &model.text,
                                            connect_search_changed[sender] => move |entry| {
                                                sender.input(ContentMsg::Search(SearchMsg::NameChanged(
                                                    entry.text().to_string(),
                                                )));
                                            } @name_handler,
                                            connect_activate[sender] => move |_| {
                                                sender.input(ContentMsg::Search(SearchMsg::Search));
                                            },
                                        },

                                        gtk::Button::with_label("搜索") {
                                            add_css_class: "suggested-action",
                                            set_valign: gtk::Align::Center,
                                            connect_clicked[sender] => move |_| {
                                                sender.input(ContentMsg::Search(SearchMsg::Search));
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
                            set_margin_start: 32,
                            set_margin_end: 32,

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
                                    sender.input(ContentMsg::Search(SearchMsg::Search));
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

            add_overlay = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 8,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::End,
                set_margin_bottom: 20,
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

            add_overlay = &gtk::Button {
                set_icon_name: "folder-download-symbolic",
                set_tooltip_text: Some("待下载列表"),
                set_halign: gtk::Align::End,
                set_valign: gtk::Align::End,
                set_margin_end: 24,
                set_margin_bottom: 24,
                add_css_class: "circular",
                add_css_class: "suggested-action",
                add_css_class: "dmcl-content-download-fab",
                #[watch]
                set_visible: model.has_pending_activity(),
                connect_clicked[sender] => move |_| {
                    sender.input(ContentMsg::Download(DownloadMsg::FabClicked));
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let PageInit {
            tab,
            args: (shell, app_window, args),
        } = init;
        let ContentDownloadArgs {
            reference,
            kind,
            game_version,
            loader,
            mode,
        } = args;
        let window: gtk::Window = app_window.upcast();
        let page_toast = PageToast::new(&root_widget);
        let config = config_store::store().config();
        let (game_dir, _) = {
            let config = config.read();
            effective_game_dir(&config, &reference.root, &reference.name)
        };
        let install_dir = game_dir.join(kind.dir());
        let (source, providers, provider_ids) = {
            let config = config.read();
            let source = config.download_source();
            let curseforge_api_key = config.download.curseforge_api_key().map(str::to_owned);
            let providers = content_providers(&source, curseforge_api_key.as_deref());
            let provider_ids = providers.ids();
            (source, providers, provider_ids)
        };
        let provider = provider_ids[0];
        let instance_game_version = game_version.clone();

        let mut game_version_options = vec![None];
        if let Some(version) = &game_version {
            game_version_options.push(Some(version.clone()));
        }

        let default_loader_tag = if kind == ContentType::Mod {
            loader.map(LoaderTag::from)
        } else {
            None
        };
        let instance_loader = default_loader_tag.as_ref().map(|tag| tag.id.clone());
        let loader = default_loader_tag.as_ref().map(|tag| tag.id.clone());
        let loader_options = if kind == ContentType::Mod {
            let mut options = vec![None];
            if let Some(tag) = default_loader_tag {
                options.push(Some(tag));
            }
            options
        } else {
            vec![None]
        };

        let icons = icon_cache();
        let concurrency = config.read().download.max_connections.max(1);
        let list = ContentList::builder()
            .launch(ContentListInit {
                activatable: true,
                show_toggle: false,
                source: source.clone(),
                icons: Arc::clone(&icons),
                concurrency,
            })
            .forward(sender.input_sender(), |out| match out {
                ContentListOut::Activated(index) => ContentMsg::Search(SearchMsg::RowOpen(index)),
                ContentListOut::NearEnd => ContentMsg::Search(SearchMsg::LoadMore),
                ContentListOut::Action { .. } => ContentMsg::Search(SearchMsg::ListActionIgnored),
            });

        let model = ContentDownloadPage {
            shell,
            config,
            page_toast,
            window,
            tab,
            reference,
            install_dir,
            kind,
            instance_game_version,
            instance_loader,
            source,
            providers: Arc::clone(&providers),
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
            icons,
            detail_dialog: None,
            pending_dialog: None,
            pending: Vec::new(),
            unresolved: Vec::new(),
            mode,
            active_parse: None,
            watch: None,
            next_token: 0,
        };
        model
            .tab
            .set_title(&download_tab_title(model.kind, &model.reference.name));
        model.tab.set_icon_name(content_icon_name(model.kind));

        let list_group = model.list.widget().clone();
        let widgets = view_output!();

        enable_dropdown_search(&widgets.game_version_dropdown);
        enable_dropdown_search(&widgets.category_dropdown);
        enable_dropdown_search(&widgets.loader_dropdown);

        // 游戏版本清单、筛选选项与目录监听在首条消息里启动，避免 init 里直接跑异步任务。
        sender.input(ContentMsg::Started);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        let output = sender.clone();
        match message {
            ContentMsg::Started => {
                self.restart_watch(&sender);
                self.load_game_versions(&sender);
                self.load_provider_options(&sender);
            }
            ContentMsg::Search(message) => self.handle_search(message, sender),
            ContentMsg::Download(message) => self.handle_download(message, sender),
        }
        self.emit_pending_dirty(&output);
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        let output = sender.clone();
        match message {
            ContentCmd::Search(message) => self.handle_search_cmd(message, sender),
            ContentCmd::Download(message) => self.handle_download_cmd(message, sender),
        }
        self.emit_pending_dirty(&output);
    }
}

impl ContentDownloadPage {
    fn emit_pending_dirty(&self, sender: &ComponentSender<Self>) {
        let _ = sender.output(ContentDownloadOut::PendingDirty(
            self.has_pending_activity(),
        ));
    }
}

impl Page for ContentDownloadPage {
    type Args = (Rc<Shell>, adw::ApplicationWindow, ContentDownloadArgs);
}

pub(crate) fn content_providers(
    source: &Source,
    curseforge_api_key: Option<&str>,
) -> Arc<Providers> {
    Arc::new(Providers::new(source.clone(), curseforge_api_key))
}

pub(crate) fn content_install_label(kind: ContentType) -> &'static str {
    match kind {
        ContentType::Mod => "安装模组",
        ContentType::ResourcePack => "安装资源包",
        ContentType::ShaderPack => "安装光影包",
    }
}

pub(super) fn download_tab_title(kind: ContentType, instance_name: &str) -> String {
    let title = content_install_label(kind);
    if instance_name.is_empty() {
        title.to_string()
    } else {
        format!("{title} · {instance_name}")
    }
}

pub(crate) fn content_icon_name(kind: ContentType) -> &'static str {
    match kind {
        ContentType::Mod => "application-x-addon-symbolic",
        ContentType::ResourcePack => "image-x-generic-symbolic",
        ContentType::ShaderPack => "applications-graphics-symbolic",
    }
}

pub(crate) fn content_kind_label(kind: ContentType) -> &'static str {
    match kind {
        ContentType::Mod => "模组",
        ContentType::ResourcePack => "资源包",
        ContentType::ShaderPack => "光影包",
    }
}

/// 游戏版本或（模组）加载器选了「全部」时，没有可用的兼容条件，不展示推荐区。
pub(super) fn allows_recommendations(
    kind: ContentType,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> bool {
    game_version.is_some() && (kind != ContentType::Mod || loader.is_some())
}
