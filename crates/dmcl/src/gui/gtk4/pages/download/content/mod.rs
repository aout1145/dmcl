//! 通用内容下载页：在线搜索项目、查看详情并解析依赖加入待下载列表。
//!
//! 页面按内容类型与目标安装目录构造；游戏版本、加载器由调用方传入实例值，用户可在顶部
//! 检索选项里修改检索条件，但依赖解析与实例兼容性始终按传入值判断。详情对话框只取版本
//! 列表做展示和选择，点击下载项时再单独取完整版本；需要确认模式的依赖解析在打开待下载
//! 列表时进行，下载任务与实例级锁串行。

mod confirm;
mod detail;
mod download;
mod pending;
mod resolve;
mod search;
mod versions;

pub(crate) use download::event_changes_content;

use std::cell::Cell;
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
use download::{ActiveParse, PendingDialogHandle, PendingSelection, TaskGuard};
pub(crate) use resolve::{download_item, download_task};
use search::{
    SearchMsg, SearchState, filter_dropdown, game_version_label, load_game_versions, loader_label,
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
    /// 关闭前是否需要确认：仅「需要确认」模式下有待下载项或正在解析依赖时置 true。
    pub pending_dirty: Rc<Cell<bool>>,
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

    // 检索控件（用 syncing 屏蔽程序更新选项时的信号）。
    syncing: Rc<Cell<bool>>,
    provider_dropdown: gtk::DropDown,
    game_version_dropdown: gtk::DropDown,
    category_dropdown: gtk::DropDown,
    sort_dropdown: gtk::DropDown,
    loader_dropdown: gtk::DropDown,
    name_entry: gtk::SearchEntry,
    options_gen: u64,

    // 搜索结果。
    search_gen: u64,
    search_state: SearchState,
    error: Option<String>,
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
    pending_dirty: Rc<Cell<bool>>,
    mode: ContentDownloadMode,
    /// 进行中的依赖解析；只在待下载窗口打开时运行，关窗会取消。
    active_parse: Option<ActiveParse>,
    watch_task: Option<TaskGuard>,
    /// 待下载窗口与解析任务共用的代次来源。
    next_token: u64,
}

#[derive(Debug)]
pub(crate) enum ContentMsg {
    Search(SearchMsg),
    Download(DownloadMsg),
}

#[relm4::component(pub(crate))]
impl SimpleComponent for ContentDownloadPage {
    type Init = PageInit<(Rc<Shell>, adw::ApplicationWindow, ContentDownloadArgs)>;
    type Input = ContentMsg;
    type Output = ();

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

                                    #[local_ref]
                                    provider_dropdown -> gtk::DropDown {},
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

                                    #[local_ref]
                                    game_version_dropdown -> gtk::DropDown {},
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

                                    #[local_ref]
                                    category_dropdown -> gtk::DropDown {},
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

                                    #[local_ref]
                                    loader_dropdown -> gtk::DropDown {},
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

                                    #[local_ref]
                                    sort_dropdown -> gtk::DropDown {},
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

                                        #[local_ref]
                                        name_entry -> gtk::SearchEntry {
                                            set_hexpand: true,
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
                                set_use_markup: true,
                                #[watch]
                                set_label: model.error.as_deref().unwrap_or(""),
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
                            list_group -> adw::PreferencesGroup {},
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
                set_visible: model.mode == ContentDownloadMode::Confirm
                    && (!model.pending.is_empty()
                        || !model.unresolved.is_empty()
                        || model.active_parse.is_some()),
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
            pending_dirty,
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

        let syncing = Rc::new(Cell::new(false));

        let provider_labels: Vec<String> = provider_ids
            .iter()
            .map(|id| id.display_name().to_string())
            .collect();
        let provider_dropdown = filter_dropdown(
            &provider_labels,
            0,
            &sender,
            &syncing,
            SearchMsg::ProviderSelected,
            false,
        );

        let mut game_version_options = vec![None];
        if let Some(version) = &game_version {
            game_version_options.push(Some(version.clone()));
        }
        let game_version_labels: Vec<String> = game_version_options
            .iter()
            .map(|value| game_version_label(value.as_deref()))
            .collect();
        let game_version_selected = game_version_options
            .iter()
            .position(|value| *value == game_version)
            .unwrap_or(0) as u32;
        let game_version_dropdown = filter_dropdown(
            &game_version_labels,
            game_version_selected,
            &sender,
            &syncing,
            SearchMsg::GameVersionSelected,
            true,
        );

        let category_dropdown = filter_dropdown(
            &["全部".to_string()],
            0,
            &sender,
            &syncing,
            SearchMsg::CategorySelected,
            true,
        );

        let sort_options = Vec::new();
        let sort = String::new();
        let sort_labels: Vec<String> = Vec::new();
        let sort_dropdown = filter_dropdown(
            &sort_labels,
            0,
            &sender,
            &syncing,
            SearchMsg::SortSelected,
            false,
        );
        // 排序格按内容取宽，把第二行剩余空间留给名称搜索。
        sort_dropdown.set_hexpand(false);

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
        let loader_labels: Vec<String> = loader_options
            .iter()
            .map(|value| loader_label(value.as_ref()))
            .collect();
        let loader_selected = loader_options
            .iter()
            .position(|value| {
                value
                    .as_ref()
                    .is_some_and(|tag| Some(&tag.id) == loader.as_ref())
            })
            .unwrap_or(0) as u32;
        let loader_dropdown = filter_dropdown(
            &loader_labels,
            loader_selected,
            &sender,
            &syncing,
            SearchMsg::LoaderSelected,
            true,
        );

        let name_entry = gtk::SearchEntry::builder().placeholder_text("名称").build();
        name_entry.connect_search_changed({
            let sender = sender.clone();
            move |entry| {
                sender.input(ContentMsg::Search(SearchMsg::NameChanged(
                    entry.text().to_string(),
                )));
            }
        });
        name_entry.connect_activate({
            let sender = sender.clone();
            move |_| {
                sender.input(ContentMsg::Search(SearchMsg::Search));
            }
        });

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

        let mut model = ContentDownloadPage {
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
            source: source.clone(),
            providers: Arc::clone(&providers),
            provider_ids,
            provider,
            game_version_options,
            game_version,
            categories: vec![None],
            category: None,
            loader_options,
            loader,
            sort_options,
            sort,
            text: String::new(),
            syncing,
            provider_dropdown,
            game_version_dropdown,
            category_dropdown,
            sort_dropdown,
            loader_dropdown,
            name_entry,
            options_gen: 0,
            search_gen: 0,
            search_state: SearchState::Loading,
            error: None,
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
            pending_dirty,
            mode,
            active_parse: None,
            watch_task: None,
            next_token: 0,
        };
        model.restart_watch();
        model
            .tab
            .set_title(&download_tab_title(model.kind, &model.reference.name));
        model.tab.set_icon_name(content_icon_name(model.kind));

        let provider_dropdown = model.provider_dropdown.clone();
        let game_version_dropdown = model.game_version_dropdown.clone();
        let category_dropdown = model.category_dropdown.clone();
        let sort_dropdown = model.sort_dropdown.clone();
        let loader_dropdown = model.loader_dropdown.clone();
        let name_entry = model.name_entry.clone();
        let list_group = model.list.widget().clone();
        let widgets = view_output!();

        // 游戏版本清单与当前下载源的筛选 / 排序选项并行加载；选项到达后再发起首次搜索。
        load_game_versions(source, sender.clone());
        model.load_provider_options(&sender);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ContentMsg::Search(message) => self.handle_search(message, sender),
            ContentMsg::Download(message) => self.handle_download(message, sender),
        }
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
