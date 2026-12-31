//! 通用内容下载页：在线浏览内容并安装到实例。
//!
//! 页面由可复用的浏览组件 [`crate::pages::browse::content::ContentBrowser`] 与安装流程
//! [`install`] 组成。浏览组件负责平台检索、筛选、结果列表、项目详情与版本选择，只向外产出
//! 被选中的项目与版本；安装流程负责内容更改确认、执行计划、任务提交与内容目录监听。页面
//! 自身保存实例上下文，把浏览结果交给安装流程，并在实例改名时同步两者的目录上下文。

mod apply;
mod install;
mod page;
mod watch;

pub(crate) use apply::{
    change_task_name, download_item_for_version, download_items_for_plan, download_plan_task,
};
pub(crate) use watch::event_changes_content;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::{ContentType, LoaderTag, ProjectSummary, Providers, VersionSummary};
use dmcl_game::VersionRef;
use dmcl_mirror::Source;

use crate::app::page_host::{Page, TabTitle};
use crate::app::{ConfigRef, PageToast, Shell};

use crate::pages::browse::content::ContentBrowser;
use install::{InstallFlow, InstallMsg};

/// 内容下载页的构造参数。
pub(crate) struct ContentDownloadArgs {
    /// 所属实例（根目录路径 + 实例名）；安装目录和实例锁都由它计算。
    pub reference: VersionRef,
    pub kind: ContentType,
    /// 实例的游戏版本；作为默认检索条件，并固定用于依赖解析与兼容性判断。
    pub game_version: Option<String>,
    /// 实例的加载器；仅模组页使用，作为默认检索条件并固定用于依赖解析与兼容性判断。
    pub loader: Option<dmcl_content::Loader>,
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
    instance_game_version: Option<String>,
    instance_loader: Option<String>,
    source: Source,
    providers: Arc<Providers>,
    browser: Controller<ContentBrowser>,
    install: InstallFlow,
}

#[derive(Debug)]
pub(crate) enum ContentMsg {
    /// 页面初始化完成后的目录监听启动（不放在 init 里直接启动异步任务）。
    Started,
    SetInstance {
        name: String,
    },
    Chosen {
        summary: Box<ProjectSummary>,
        version: Box<VersionSummary>,
    },
    Install(InstallMsg),
}

/// 页面后台命令结果。
#[derive(Debug)]
pub(crate) enum ContentCmd {
    /// 内容已下载，但清理旧文件失败。
    CleanupFailed(String),
    /// 内容目录发生变化，需要刷新已打开详情里的已安装标记。
    ContentDirChanged,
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
        ContentType::Modpack => panic!("整合包不是实例内容类型，没有安装标签"),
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

pub(crate) use crate::pages::browse::content::content_icon_name;

pub(crate) fn content_kind_label(kind: ContentType) -> &'static str {
    match kind {
        ContentType::Mod => "模组",
        ContentType::ResourcePack => "资源包",
        ContentType::ShaderPack => "光影包",
        ContentType::Modpack => panic!("整合包不是实例内容类型，没有内容标签"),
    }
}

/// 实例的加载器 id：只有模组页需要按加载器解析依赖与判断兼容性。
pub(super) fn instance_loader_id(
    kind: ContentType,
    loader: Option<dmcl_content::Loader>,
) -> Option<String> {
    (kind == ContentType::Mod)
        .then(|| loader.map(|loader| LoaderTag::from(loader).id))
        .flatten()
}
