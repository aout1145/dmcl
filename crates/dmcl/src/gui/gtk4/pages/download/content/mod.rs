//! 通用内容下载页：在线搜索项目、查看详情并解析依赖加入待下载列表。
//!
//! 页面按内容类型与目标安装目录构造；游戏版本、加载器由调用方传入实例值，用户可在顶部
//! 检索选项里修改检索条件，但依赖解析与实例兼容性始终按传入值判断。详情对话框只取版本
//! 列表做展示和选择，点击下载项时再单独取完整版本并递归解析 Required 依赖。

mod confirm;
mod detail;
mod pending;
mod resolve;
mod versions;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::provider::Provider;
use dmcl_content::provider::curseforge::{CurseForge, effective_api_key};
use dmcl_content::provider::modrinth::Modrinth;
use dmcl_content::{
    Category, ContentType, InstalledIndex, Loader, LoaderTag, ProjectSummary, ProviderId,
    Providers, ResolvedContent, SearchPage, SearchQuery, SortTag, add_with_dependencies,
};
use dmcl_mcmeta::source::McMetaSource;
use dmcl_mirror::Source;

use crate::config::ContentDownloadMode;
use crate::gui::gtk4::app::page_host::{Page, PageInit, TabTitle};
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::widgets::content_list::{
    ContentList, ContentListEntry, ContentListInit, ContentListItem, ContentListMsg, ContentListOut,
};
use crate::gui::gtk4::widgets::online_icon::{IconCache, icon_cache};

use detail::{DetailDialog, DetailInit, DetailOut};
use pending::{PendingDialog, PendingInit, PendingMsg, PendingOut};
use resolve::{ResolveDownloadInit, resolve_download_task};
pub(crate) use resolve::{download_item, download_items, download_task};

/// 搜索每页条数。
const SEARCH_LIMIT: u32 = 40;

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
    /// 所属实例名；显示在下载页标签标题里。
    pub instance_name: String,
    /// 内容安装目录（如 `.../mods`）。
    pub install_dir: PathBuf,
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
    instance_name: String,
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
    pending_dialog: Option<Controller<PendingDialog>>,
    pending: Vec<ResolvedContent>,
    pending_dirty: Rc<Cell<bool>>,
    mode: ContentDownloadMode,
    installed: InstalledIndexState,
}

/// 已装索引缓存与在途解析的代次状态：目录变化递增 `epoch`，切换实例作废当前解析。
#[derive(Default)]
struct InstalledIndexState {
    index: Option<InstalledIndex>,
    epoch: u64,
    next_parse_id: u64,
    active_parse: Option<u64>,
}

impl InstalledIndexState {
    fn invalidate(&mut self) {
        self.epoch += 1;
        self.index = None;
    }

    fn cancel_parse(&mut self) {
        self.active_parse = None;
    }

    fn begin_parse(&mut self) -> (u64, u64) {
        self.next_parse_id += 1;
        let parse_id = self.next_parse_id;
        self.active_parse = Some(parse_id);
        (parse_id, self.epoch)
    }

    /// 结束指定解析；已作废时返回 `None`，否则返回扫描索引能否写回缓存。
    fn finish_parse(&mut self, parse_id: u64, cache_epoch: u64) -> Option<bool> {
        if self.active_parse != Some(parse_id) {
            return None;
        }
        self.active_parse = None;
        Some(cache_epoch == self.epoch)
    }

    fn is_busy(&self) -> bool {
        self.active_parse.is_some()
    }

    fn store(&mut self, index: InstalledIndex) {
        self.index = Some(index);
    }
}

#[derive(Debug)]
pub(crate) struct AddOutcome {
    pending: Vec<ResolvedContent>,
    added: usize,
    scanned: Option<InstalledIndex>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchState {
    Loading,
    Ready,
    Empty,
    Failed,
}

impl SearchState {
    fn stack_page(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready => "list",
            Self::Empty => "empty",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug)]
pub(crate) enum ContentMsg {
    Search,
    LoadMore,
    SearchLoaded {
        generation: u64,
        result: Result<SearchPage, String>,
        append: bool,
    },
    RowOpen(usize),
    GameVersionsLoaded(Result<Vec<String>, String>),
    ProviderOptionsLoaded {
        generation: u64,
        provider: ProviderId,
        result: Result<(Vec<Category>, Vec<LoaderTag>), String>,
    },
    ProviderSelected(u32),
    GameVersionSelected(u32),
    CategorySelected(u32),
    SortSelected(u32),
    LoaderSelected(u32),
    NameChanged(String),
    SetInstance {
        name: String,
        install_dir: Option<PathBuf>,
    },
    DetailOut(DetailOut),
    AddResolved {
        result: Result<AddOutcome, String>,
        parse_id: u64,
        cache_epoch: u64,
    },
    InvalidateInstalledIndex {
        install_dir: PathBuf,
    },
    FabClicked,
    PendingOut(PendingOut),
    /// 在线结果列表不显示本地内容的功能按钮；保留分支满足输出类型。
    ListActionIgnored,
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
                                                sender.input(ContentMsg::Search);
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
                                    sender.input(ContentMsg::Search);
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
                    && (!model.pending.is_empty() || model.installed.is_busy()),
                connect_clicked[sender] => move |_| {
                    sender.input(ContentMsg::FabClicked);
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
            instance_name,
            install_dir,
            kind,
            game_version,
            loader,
            mode,
            pending_dirty,
        } = args;
        let window: gtk::Window = app_window.upcast();
        let page_toast = PageToast::new(&root_widget);
        let config = config_store::store().config();
        let (source, providers, provider_ids) = {
            let config = config.read();
            let source = config.download_source();
            let curseforge_api_key = config.download.curseforge_api_key().map(str::to_owned);
            let (providers, provider_ids) =
                content_providers(&source, curseforge_api_key.as_deref());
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
            ContentMsg::ProviderSelected,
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
            ContentMsg::GameVersionSelected,
            true,
        );

        let category_dropdown = filter_dropdown(
            &["全部".to_string()],
            0,
            &sender,
            &syncing,
            ContentMsg::CategorySelected,
            true,
        );

        let sort_options = provider_sorts(&providers, provider);
        let sort = sort_options
            .first()
            .map(|option| option.id.clone())
            .unwrap_or_default();
        let sort_labels: Vec<String> = sort_options
            .iter()
            .map(|option| option.name.clone())
            .collect();
        let sort_dropdown = filter_dropdown(
            &sort_labels,
            0,
            &sender,
            &syncing,
            ContentMsg::SortSelected,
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
            ContentMsg::LoaderSelected,
            true,
        );

        let name_entry = gtk::SearchEntry::builder().placeholder_text("名称").build();
        name_entry.connect_search_changed({
            let sender = sender.clone();
            move |entry| {
                sender.input(ContentMsg::NameChanged(entry.text().to_string()));
            }
        });
        name_entry.connect_activate({
            let sender = sender.clone();
            move |_| {
                sender.input(ContentMsg::Search);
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
                ContentListOut::Activated(index) => ContentMsg::RowOpen(index),
                ContentListOut::NearEnd => ContentMsg::LoadMore,
                ContentListOut::Action { .. } => ContentMsg::ListActionIgnored,
            });

        let mut model = ContentDownloadPage {
            shell,
            config,
            page_toast,
            window,
            tab,
            instance_name,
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
            pending_dirty,
            mode,
            installed: InstalledIndexState::default(),
        };
        model
            .tab
            .set_title(&download_tab_title(model.kind, &model.instance_name));

        let provider_dropdown = model.provider_dropdown.clone();
        let game_version_dropdown = model.game_version_dropdown.clone();
        let category_dropdown = model.category_dropdown.clone();
        let sort_dropdown = model.sort_dropdown.clone();
        let loader_dropdown = model.loader_dropdown.clone();
        let name_entry = model.name_entry.clone();
        let list_group = model.list.widget().clone();
        let widgets = view_output!();

        // 游戏版本清单与当前下载源的类别 / 加载器并行加载。
        load_game_versions(source, sender.clone());
        model.load_provider_options(&sender);
        sender.input(ContentMsg::Search);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ContentMsg::Search => self.start_search(&sender),
            ContentMsg::LoadMore => self.load_more(&sender),
            ContentMsg::SearchLoaded {
                generation,
                result,
                append,
            } => {
                if generation != self.search_gen {
                    return;
                }
                if append {
                    self.loading_more = false;
                    match result {
                        Ok(page) => {
                            let new_items = page.items;
                            let received = new_items.len();
                            if let Some(total) = page.total {
                                self.total = Some(total);
                            }
                            let entries = new_items
                                .iter()
                                .map(|summary| content_list_entry(summary, self.kind))
                                .collect();
                            self.results.extend(new_items);
                            self.has_more = page_has_more(self.total, self.results.len(), received);
                            self.error = None;
                            self.update_results_title();
                            let _ = self
                                .list
                                .sender()
                                .send(ContentListMsg::AppendItems(entries));
                        }
                        Err(err) => {
                            self.update_results_title();
                            self.shell
                                .page_toast(&self.page_toast, &format!("加载更多失败：{err}"));
                        }
                    }
                    return;
                }
                match result {
                    Ok(page) if page.items.is_empty() => {
                        self.search_state = SearchState::Empty;
                        self.error = None;
                        self.results.clear();
                        self.total = page.total;
                        self.has_more = false;
                        self.list.widget().set_title("");
                        let _ = self
                            .list
                            .sender()
                            .send(ContentListMsg::SetItems(Vec::new()));
                    }
                    Ok(page) => {
                        let received = page.items.len();
                        self.search_state = SearchState::Ready;
                        self.error = None;
                        self.results = page.items;
                        self.total = page.total;
                        self.has_more = page_has_more(self.total, self.results.len(), received);
                        self.update_results_title();
                        let entries = self
                            .results
                            .iter()
                            .map(|summary| content_list_entry(summary, self.kind))
                            .collect();
                        let _ = self.list.sender().send(ContentListMsg::SetItems(entries));
                    }
                    Err(err) => {
                        self.search_state = SearchState::Failed;
                        self.error = Some(glib::markup_escape_text(&err).to_string());
                        self.results.clear();
                        self.total = None;
                        self.has_more = false;
                        self.list.widget().set_title("");
                        let _ = self
                            .list
                            .sender()
                            .send(ContentListMsg::SetItems(Vec::new()));
                    }
                }
            }
            ContentMsg::RowOpen(index) => {
                let Some(summary) = self.results.get(index).cloned() else {
                    return;
                };
                let loader = if self.kind == ContentType::Mod {
                    self.loader.clone()
                } else {
                    None
                };
                let controller = DetailDialog::builder()
                    .launch(DetailInit {
                        window: self.window.clone(),
                        summary,
                        providers: Arc::clone(&self.providers),
                        source: self.source.clone(),
                        icons: Arc::clone(&self.icons),
                        game_version: self.game_version.clone(),
                        loader,
                        instance_game_version: self.instance_game_version.clone(),
                        instance_loader: self.instance_loader.clone(),
                        kind: self.kind,
                        concurrency: self.config.read().download.max_connections.max(1),
                    })
                    .forward(sender.input_sender(), ContentMsg::DetailOut);
                self.detail_dialog = Some(controller);
            }
            ContentMsg::GameVersionsLoaded(Ok(versions)) => {
                let current = self.game_version.clone();
                let mut options = vec![None];
                for version in versions {
                    if !options.contains(&Some(version.clone())) {
                        options.push(Some(version));
                    }
                }
                if let Some(current) = &current
                    && !options
                        .iter()
                        .any(|value| value.as_deref() == Some(current.as_str()))
                {
                    options.push(Some(current.clone()));
                }
                self.game_version_options = options;
                self.sync_game_version_dropdown();
            }
            ContentMsg::GameVersionsLoaded(Err(err)) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("获取游戏版本失败：{err}"));
            }
            ContentMsg::ProviderOptionsLoaded {
                generation,
                provider,
                result,
            } => {
                if generation != self.options_gen || provider != self.provider {
                    return;
                }
                match result {
                    Ok((categories, loaders)) => {
                        self.categories = std::iter::once(None)
                            .chain(categories.into_iter().map(Some))
                            .collect();
                        if let Some(selected) = &self.category
                            && !self
                                .categories
                                .iter()
                                .any(|item| item.as_ref().is_some_and(|c| &c.id == selected))
                        {
                            self.category = None;
                        }
                        self.sync_category_dropdown();
                        if self.kind == ContentType::Mod {
                            let mut options: Vec<Option<LoaderTag>> = vec![None];
                            for loader in loaders {
                                if !options
                                    .iter()
                                    .flatten()
                                    .any(|existing| existing.id == loader.id)
                                {
                                    options.push(Some(loader));
                                }
                            }
                            if let Some(current) = &self.loader
                                && !options
                                    .iter()
                                    .flatten()
                                    .any(|existing| existing.id == *current)
                            {
                                options
                                    .push(Some(LoaderTag::new(current.clone(), current.clone())));
                            }
                            self.loader_options = options;
                            self.sync_loader_dropdown();
                        }
                    }
                    Err(err) => {
                        self.shell
                            .page_toast(&self.page_toast, &format!("获取检索选项失败：{err}"));
                    }
                }
            }
            ContentMsg::ProviderSelected(index) => {
                let Some(provider) = self.provider_ids.get(index as usize).copied() else {
                    return;
                };
                if provider == self.provider {
                    return;
                }
                self.provider = provider;
                self.category = None;
                self.categories = vec![None];
                self.sync_category_dropdown();
                self.sort_options = provider_sorts(&self.providers, provider);
                if !self
                    .sort_options
                    .iter()
                    .any(|option| option.id == self.sort)
                {
                    self.sort = self
                        .sort_options
                        .first()
                        .map(|option| option.id.clone())
                        .unwrap_or_default();
                }
                self.sync_sort_dropdown();
                self.load_provider_options(&sender);
                self.start_search(&sender);
            }
            ContentMsg::GameVersionSelected(index) => {
                self.game_version = self
                    .game_version_options
                    .get(index as usize)
                    .cloned()
                    .flatten();
                self.start_search(&sender);
            }
            ContentMsg::CategorySelected(index) => {
                self.category = self
                    .categories
                    .get(index as usize)
                    .and_then(|item| item.as_ref())
                    .map(|category| category.id.clone());
                self.start_search(&sender);
            }
            ContentMsg::SortSelected(index) => {
                let Some(sort) = self.sort_options.get(index as usize).cloned() else {
                    return;
                };
                self.sort = sort.id;
                self.start_search(&sender);
            }
            ContentMsg::LoaderSelected(index) => {
                self.loader = self
                    .loader_options
                    .get(index as usize)
                    .and_then(|option| option.as_ref())
                    .map(|tag| tag.id.clone());
                self.start_search(&sender);
            }
            ContentMsg::NameChanged(text) => self.text = text,
            ContentMsg::SetInstance { name, install_dir } => {
                self.instance_name = name;
                if let Some(install_dir) = install_dir {
                    self.install_dir = install_dir;
                }
                self.installed.invalidate();
                self.installed.cancel_parse();
                self.set_pending_dialog_loading(false);
                self.sync_close_dirty();
                self.tab
                    .set_title(&download_tab_title(self.kind, &self.instance_name));
            }
            ContentMsg::DetailOut(out) => match out {
                DetailOut::Chosen {
                    summary,
                    version,
                    optional,
                } => match self.mode {
                    ContentDownloadMode::NoConfirm => {
                        let task_name = format!("下载 {}", summary.name);
                        let (source, game, curseforge_api_key, concurrency) = self.download_setup();
                        let graph = resolve_download_task(ResolveDownloadInit {
                            providers: Arc::clone(&self.providers),
                            kind: self.kind,
                            install_dir: self.install_dir.clone(),
                            game_version: self.instance_game_version.clone(),
                            loader: self.instance_loader.clone(),
                            summary: *summary,
                            version: *version,
                            optional,
                            concurrency,
                            source,
                            curseforge_api_key,
                            game,
                            name: task_name.clone(),
                        });
                        match graph {
                            Ok(graph) => {
                                let _handle = self.shell.run(task_name, graph);
                            }
                            Err(err) => {
                                self.shell.page_toast(
                                    &self.page_toast,
                                    &format!("无法提交下载：{err:#}"),
                                );
                            }
                        }
                    }
                    ContentDownloadMode::Confirm => {
                        if self.installed.is_busy() {
                            self.shell
                                .page_toast(&self.page_toast, "正在解析依赖，请稍候");
                            return;
                        }
                        let (parse_id, cache_epoch) = self.installed.begin_parse();
                        self.sync_close_dirty();
                        self.set_pending_dialog_loading(true);
                        let providers = Arc::clone(&self.providers);
                        let kind = self.kind;
                        let install_dir = self.install_dir.clone();
                        let game_version = self.instance_game_version.clone();
                        let loader = self.instance_loader.clone();
                        let mut pending = self.pending.clone();
                        let previous_count = pending.len();
                        let concurrency = self.config.read().download.max_connections.max(1);
                        let installed_index = self.installed.index.clone();
                        let sender = sender.clone();
                        relm4::spawn(async move {
                            let result: Result<AddOutcome, String> = async {
                                let scanned = add_with_dependencies(
                                    &providers,
                                    kind,
                                    &install_dir,
                                    installed_index.as_ref(),
                                    game_version.as_deref(),
                                    loader.as_deref(),
                                    &mut pending,
                                    *summary,
                                    *version,
                                    &optional,
                                    concurrency,
                                )
                                .await
                                .map_err(|err| format!("{err:#}"))?;
                                let added = pending.len().saturating_sub(previous_count);
                                Ok(AddOutcome {
                                    pending,
                                    added,
                                    scanned,
                                })
                            }
                            .await;
                            let _ = sender.input_sender().send(ContentMsg::AddResolved {
                                result,
                                parse_id,
                                cache_epoch,
                            });
                        });
                    }
                },
                DetailOut::Closed => self.detail_dialog = None,
            },
            ContentMsg::AddResolved {
                result,
                parse_id,
                cache_epoch,
            } => {
                // 切换实例会作废在途解析；其余情况只丢弃过期的扫描索引缓存。
                let Some(cache_valid) = self.installed.finish_parse(parse_id, cache_epoch) else {
                    return;
                };
                match result {
                    Ok(AddOutcome {
                        pending,
                        added,
                        scanned,
                    }) => {
                        if cache_valid && let Some(installed) = scanned {
                            self.installed.store(installed);
                        }
                        self.pending = pending;
                        self.sync_pending_dialog();
                        self.shell.page_toast(
                            &self.page_toast,
                            &format!("已加入 {added} 项，当前共 {} 项待下载", self.pending.len()),
                        );
                    }
                    Err(err) => {
                        self.sync_pending_dialog();
                        self.shell
                            .page_toast(&self.page_toast, &format!("加入待下载列表失败：{err}"));
                    }
                }
                self.sync_close_dirty();
            }
            ContentMsg::InvalidateInstalledIndex { install_dir } => {
                if self.install_dir == install_dir {
                    self.installed.invalidate();
                }
            }
            ContentMsg::FabClicked => {
                if let Some(dialog) = &self.pending_dialog {
                    dialog.widget().present(Some(&self.window));
                    return;
                }
                let controller = PendingDialog::builder()
                    .launch(PendingInit {
                        window: self.window.clone(),
                        providers: Arc::clone(&self.providers),
                        pending: self.pending.clone(),
                        loading: self.installed.is_busy(),
                        source: self.source.clone(),
                        icons: Arc::clone(&self.icons),
                        game_version: self.game_version.clone(),
                        loader: if self.kind == ContentType::Mod {
                            self.loader.clone()
                        } else {
                            None
                        },
                        kind: self.kind,
                    })
                    .forward(sender.input_sender(), ContentMsg::PendingOut);
                self.pending_dialog = Some(controller);
            }
            ContentMsg::PendingOut(out) => match out {
                PendingOut::Remove(index) => {
                    if index < self.pending.len() {
                        self.pending.remove(index);
                        self.sync_pending_dialog();
                        self.sync_close_dirty();
                    }
                }
                PendingOut::Replace { index, version } => {
                    if let Some(item) = self.pending.get_mut(index) {
                        item.version = *version;
                        self.sync_pending_dialog();
                    }
                }
                PendingOut::Submit => self.submit_downloads(&sender),
                PendingOut::Closed => self.pending_dialog = None,
            },
            ContentMsg::ListActionIgnored => {}
        }
    }
}

impl ContentDownloadPage {
    fn load_provider_options(&mut self, sender: &ComponentSender<Self>) {
        self.options_gen += 1;
        let generation = self.options_gen;
        let provider_id = self.provider;
        let kind = self.kind;
        let providers = Arc::clone(&self.providers);
        let sender = sender.clone();
        relm4::spawn(async move {
            let result = match providers.get(provider_id) {
                Some(provider) => {
                    let (categories, loaders) =
                        tokio::join!(provider.categories(kind), provider.loaders(kind));
                    match (categories, loaders) {
                        (Ok(categories), Ok(loaders)) => Ok((categories, loaders)),
                        (Ok(categories), Err(_)) => Ok((categories, Vec::new())),
                        (Err(err), _) => Err(format!("{err:#}")),
                    }
                }
                None => Err("未注册该下载源".to_string()),
            };
            let _ = sender
                .input_sender()
                .send(ContentMsg::ProviderOptionsLoaded {
                    generation,
                    provider: provider_id,
                    result,
                });
        });
    }

    fn sync_game_version_dropdown(&self) {
        let labels: Vec<String> = self
            .game_version_options
            .iter()
            .map(|value| game_version_label(value.as_deref()))
            .collect();
        let selected = self
            .game_version_options
            .iter()
            .position(|value| *value == self.game_version)
            .unwrap_or(0) as u32;
        sync_dropdown(
            &self.game_version_dropdown,
            &labels,
            selected,
            &self.syncing,
        );
    }

    fn sync_category_dropdown(&self) {
        let labels: Vec<String> = self
            .categories
            .iter()
            .map(|category| {
                category
                    .as_ref()
                    .map(|category| category.name.clone())
                    .unwrap_or_else(|| "全部".to_string())
            })
            .collect();
        let selected = self
            .categories
            .iter()
            .position(|category| {
                category
                    .as_ref()
                    .is_some_and(|category| Some(&category.id) == self.category.as_ref())
            })
            .unwrap_or(0) as u32;
        sync_dropdown(&self.category_dropdown, &labels, selected, &self.syncing);
    }

    fn sync_loader_dropdown(&self) {
        let labels: Vec<String> = self
            .loader_options
            .iter()
            .map(|loader| loader_label(loader.as_ref()))
            .collect();
        let selected = self
            .loader_options
            .iter()
            .position(|loader| {
                loader
                    .as_ref()
                    .is_some_and(|tag| Some(&tag.id) == self.loader.as_ref())
            })
            .unwrap_or(0) as u32;
        sync_dropdown(&self.loader_dropdown, &labels, selected, &self.syncing);
    }

    fn sync_sort_dropdown(&self) {
        let labels: Vec<String> = self
            .sort_options
            .iter()
            .map(|option| option.name.clone())
            .collect();
        let selected = self
            .sort_options
            .iter()
            .position(|option| option.id == self.sort)
            .unwrap_or(0) as u32;
        sync_dropdown(&self.sort_dropdown, &labels, selected, &self.syncing);
    }

    fn search_query(&self, offset: u32) -> SearchQuery {
        SearchQuery {
            text: self.text.trim().to_string(),
            kind: self.kind,
            game_version: self.game_version.clone(),
            loader: if self.kind == ContentType::Mod {
                self.loader.clone()
            } else {
                None
            },
            category: self.category.clone(),
            sort: self.sort.clone(),
            offset,
            limit: SEARCH_LIMIT,
        }
    }

    fn update_results_title(&self) {
        if self.results.is_empty() {
            self.list.widget().set_title("");
            return;
        }
        let title = match self.total {
            Some(total) => format!("搜索结果（{total}）"),
            None => "搜索结果".to_string(),
        };
        self.list.widget().set_title(&title);
    }

    fn start_search(&mut self, sender: &ComponentSender<Self>) {
        self.search_gen += 1;
        let generation = self.search_gen;
        self.search_state = SearchState::Loading;
        self.error = None;
        self.results.clear();
        self.total = None;
        self.has_more = false;
        self.loading_more = false;
        self.list.widget().set_title("");
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetItems(Vec::new()));

        let provider_id = self.provider;
        let query = self.search_query(0);
        let providers = Arc::clone(&self.providers);
        let sender = sender.clone();
        relm4::spawn(async move {
            let result = match providers.get(provider_id) {
                Some(provider) => provider
                    .search(&query)
                    .await
                    .map_err(|err| format!("{err:#}")),
                None => Err("未注册该下载源".to_string()),
            };
            let _ = sender.input_sender().send(ContentMsg::SearchLoaded {
                generation,
                result,
                append: false,
            });
        });
    }

    fn load_more(&mut self, sender: &ComponentSender<Self>) {
        if self.search_state != SearchState::Ready || self.loading_more || !self.has_more {
            return;
        }
        self.loading_more = true;
        let generation = self.search_gen;
        let provider_id = self.provider;
        let query = self.search_query(self.results.len() as u32);
        let providers = Arc::clone(&self.providers);
        let sender = sender.clone();
        relm4::spawn(async move {
            let result = match providers.get(provider_id) {
                Some(provider) => provider
                    .search(&query)
                    .await
                    .map_err(|err| format!("{err:#}")),
                None => Err("未注册该下载源".to_string()),
            };
            let _ = sender.input_sender().send(ContentMsg::SearchLoaded {
                generation,
                result,
                append: true,
            });
        });
    }

    fn sync_pending_dialog(&self) {
        if let Some(dialog) = &self.pending_dialog {
            let _ = dialog
                .sender()
                .send(PendingMsg::SetItems(self.pending.clone()));
        }
    }

    fn sync_close_dirty(&self) {
        self.pending_dirty.set(
            self.mode == ContentDownloadMode::Confirm
                && (!self.pending.is_empty() || self.installed.is_busy()),
        );
    }

    fn set_pending_dialog_loading(&self, loading: bool) {
        if let Some(dialog) = &self.pending_dialog {
            let _ = dialog.sender().send(PendingMsg::SetLoading(loading));
        }
    }

    fn download_setup(&self) -> (Source, dmcl_game::GameFilesOptions, Option<String>, usize) {
        let config = self.config.read();
        let source = config.download_source();
        let game = config.game_files_options(source.clone());
        let curseforge_api_key =
            effective_api_key(config.download.curseforge_api_key()).map(str::to_owned);
        let concurrency = config.download.max_connections.max(1);
        (source, game, curseforge_api_key, concurrency)
    }

    /// 手动提交待下载列表：切到任务对话框并提示结果。
    fn submit_downloads(&mut self, sender: &ComponentSender<Self>) {
        if self.pending.is_empty() {
            return;
        }
        let (source, game, curseforge_api_key, _) = self.download_setup();
        let items = match download_items(
            &self.pending,
            &self.install_dir,
            &source,
            curseforge_api_key.as_deref(),
        ) {
            Ok(items) => items,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交下载：{err:#}"));
                return;
            }
        };
        let count = self.pending.len();
        let task_name = format!("下载 {count} 个{}", content_kind_label(self.kind));
        let graph = match download_task(game, items, task_name.clone()) {
            Ok(graph) => graph,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交下载：{err:#}"));
                return;
            }
        };
        let handle = self.shell.run(task_name, graph);
        // 下载结束（成功、失败或取消）后文件目录都可能已变化；本次解析若发生在下载
        // 进行中会缓存缺少在途文件的索引，因此完成后再次失效，避免长期复用旧索引。
        let result_install_dir = self.install_dir.clone();
        let sender = sender.clone();
        relm4::spawn(async move {
            let _ = handle.finished().await;
            let _ = sender
                .input_sender()
                .send(ContentMsg::InvalidateInstalledIndex {
                    install_dir: result_install_dir,
                });
        });
        self.pending.clear();
        self.installed.invalidate();
        self.sync_pending_dialog();
        self.sync_close_dirty();
        self.shell.open_tasks();
        self.shell
            .page_toast(&self.page_toast, &format!("已提交 {count} 项下载任务"));
    }
}

impl Page for ContentDownloadPage {
    type Args = (Rc<Shell>, adw::ApplicationWindow, ContentDownloadArgs);
}

fn filter_dropdown(
    labels: &[String],
    selected: u32,
    sender: &ComponentSender<ContentDownloadPage>,
    syncing: &Rc<Cell<bool>>,
    map: fn(u32) -> ContentMsg,
    searchable: bool,
) -> gtk::DropDown {
    let dropdown = gtk::DropDown::builder()
        .model(&string_list(labels))
        .selected(selected)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    if searchable {
        enable_dropdown_search(&dropdown);
    }
    dropdown.connect_selected_notify({
        let sender = sender.clone();
        let syncing = Rc::clone(syncing);
        move |dropdown| {
            if !syncing.get() {
                sender.input(map(dropdown.selected()));
            }
        }
    });
    dropdown
}

fn sync_dropdown(
    dropdown: &gtk::DropDown,
    labels: &[String],
    selected: u32,
    syncing: &Rc<Cell<bool>>,
) {
    syncing.set(true);
    dropdown.set_model(Some(&string_list(labels)));
    dropdown.set_selected(selected);
    syncing.set(false);
}

fn provider_sorts(providers: &Providers, provider: ProviderId) -> Vec<SortTag> {
    providers
        .get(provider)
        .map(|provider| provider.sorts())
        .unwrap_or_default()
}

pub(crate) fn content_providers(
    source: &Source,
    curseforge_api_key: Option<&str>,
) -> (Arc<Providers>, Vec<ProviderId>) {
    let mut entries: Vec<(ProviderId, Arc<dyn Provider>)> = vec![(
        ProviderId::Modrinth,
        Arc::new(Modrinth::new(source.clone())),
    )];
    let mut provider_ids = vec![ProviderId::Modrinth];
    if let Some(api_key) = effective_api_key(curseforge_api_key) {
        entries.push((
            ProviderId::CurseForge,
            Arc::new(CurseForge::new(source.clone(), api_key)),
        ));
        provider_ids.push(ProviderId::CurseForge);
    }
    (Arc::new(Providers::new(entries)), provider_ids)
}

fn enable_dropdown_search(dropdown: &gtk::DropDown) {
    let expression = gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        None::<gtk::Expression>,
        "string",
    );
    dropdown.set_expression(Some(expression));
    dropdown.set_enable_search(true);
}

fn load_game_versions(source: Source, sender: ComponentSender<ContentDownloadPage>) {
    relm4::spawn(async move {
        let result = source
            .fetch_version_manifest()
            .await
            .map(|manifest| {
                manifest
                    .versions
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect()
            })
            .map_err(|err| format!("{err:#}"));
        let _ = sender
            .input_sender()
            .send(ContentMsg::GameVersionsLoaded(result));
    });
}

fn string_list(labels: &[String]) -> gtk::StringList {
    let values: Vec<&str> = labels.iter().map(String::as_str).collect();
    gtk::StringList::new(&values)
}

fn page_has_more(total: Option<u64>, loaded: usize, received: usize) -> bool {
    if received == 0 {
        return false;
    }
    match total {
        Some(total) => (loaded as u64) < total,
        None => received >= SEARCH_LIMIT as usize,
    }
}

pub(crate) fn content_install_label(kind: ContentType) -> &'static str {
    match kind {
        ContentType::Mod => "安装模组",
        ContentType::ResourcePack => "安装资源包",
        ContentType::ShaderPack => "安装光影包",
    }
}

fn download_tab_title(kind: ContentType, instance_name: &str) -> String {
    let title = content_install_label(kind);
    if instance_name.is_empty() {
        title.to_string()
    } else {
        format!("{title} · {instance_name}")
    }
}

fn game_version_label(version: Option<&str>) -> String {
    version.unwrap_or("全部").to_string()
}

fn loader_label(loader: Option<&LoaderTag>) -> String {
    loader
        .map(|loader| loader.name.clone())
        .unwrap_or_else(|| "全部".to_string())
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

fn ordered_loaders(summary: &ProjectSummary, kind: ContentType) -> Vec<&LoaderTag> {
    let mainstream: &[&str] = match kind {
        ContentType::Mod => &["fabric", "forge", "neoforge"],
        ContentType::ShaderPack => &["iris", "optifine"],
        ContentType::ResourcePack => &[],
    };
    let mut ordered: Vec<&LoaderTag> = mainstream
        .iter()
        .filter_map(|id| summary.loaders.iter().find(|loader| loader.id == *id))
        .collect();
    let mut others: Vec<&LoaderTag> = summary
        .loaders
        .iter()
        .filter(|loader| !ordered.iter().any(|picked| picked.id == loader.id))
        .collect();
    others.sort_by(|left, right| left.id.cmp(&right.id));
    others.dedup_by(|left, right| left.id == right.id);
    ordered.extend(others);
    ordered
}

fn content_list_entry(summary: &ProjectSummary, kind: ContentType) -> ContentListEntry {
    let loaders = ordered_loaders(summary, kind);
    let title_suffix = (!summary.categories.is_empty()).then(|| {
        summary
            .categories
            .iter()
            .map(|category| category.name.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    });
    let item = ContentListItem {
        title: summary.name.clone(),
        title_suffix,
        description: summary.description.clone(),
        badges: loaders.iter().map(|loader| loader.name.clone()).collect(),
        disabled: false,
        tooltip: None,
        icon_name: content_icon_name(kind),
        icon_url: summary.icon_url.clone(),
    };
    ContentListEntry {
        item,
        icon: None,
        icon_digest: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_content::model::ProjectRef;

    #[test]
    fn summary_maps_to_shared_list_item() {
        let summary = ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "p"),
            slug: "sodium".to_string(),
            page_url: String::new(),
            name: "Sodium".to_string(),
            description: "Faster rendering".to_string(),
            categories: vec![
                Category::new("optimization", "优化"),
                Category::new("library", "前置库"),
            ],
            loaders: vec![
                LoaderTag::new("quilt", "Quilt"),
                LoaderTag::new("paper", "Paper"),
                LoaderTag::new("neoforge", "NeoForge"),
                LoaderTag::new("fabric", "Fabric"),
            ],
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 0,
        };

        let entry = content_list_entry(&summary, ContentType::Mod);
        assert_eq!(entry.item.title, "Sodium");
        assert_eq!(entry.item.title_suffix.as_deref(), Some("优化 / 前置库"));
        assert_eq!(entry.item.description, "Faster rendering");
        assert_eq!(entry.item.badges, ["Fabric", "NeoForge", "Paper", "Quilt"]);
        assert!(!entry.item.disabled);
    }

    #[test]
    fn installed_index_state_tracks_cache_epoch_and_active_parse() {
        let mut state = InstalledIndexState::default();
        let (first, first_epoch) = state.begin_parse();
        assert!(state.is_busy());
        state.store(InstalledIndex::default());
        state.invalidate();
        assert!(state.index.is_none());
        // 同实例的目录失效只阻止旧扫描索引写回，解析结果仍可交付。
        assert_eq!(state.finish_parse(first, first_epoch), Some(false));
        assert!(!state.is_busy());

        let (second, second_epoch) = state.begin_parse();
        state.invalidate();
        state.cancel_parse();
        let (third, third_epoch) = state.begin_parse();
        // 切换实例作废的解析不能交付，也不能清掉新解析的忙碌状态。
        assert_eq!(state.finish_parse(second, second_epoch), None);
        assert!(state.is_busy());
        assert_eq!(state.finish_parse(third, third_epoch), Some(true));
        assert!(!state.is_busy());
        assert_eq!(state.finish_parse(third, third_epoch), None);
    }
}
