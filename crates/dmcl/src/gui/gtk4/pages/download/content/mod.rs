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
mod page;
mod pending;
mod resolve;
mod search;
mod versions;

pub(crate) use download::event_changes_content;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::{
    Category, ContentType, Loader, LoaderTag, ProjectSummary, ProviderId, Providers,
    ResolvedContent, SortTag,
};
use dmcl_game::VersionRef;
use dmcl_mirror::Source;

use crate::config::ContentDownloadMode;
use crate::gui::gtk4::app::page_host::{Page, TabTitle};
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell};
use crate::gui::gtk4::widgets::content_list::ContentList;
use crate::gui::gtk4::widgets::online_icon::IconCache;

use detail::DetailDialog;
pub(crate) use download::DownloadMsg;
use download::{ActiveParse, DownloadCmd, PendingDialogHandle, PendingSelection, WatchHandle};
pub(crate) use resolve::{download_item, download_task};
use search::{SearchCmd, SearchMsg, SearchState};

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
