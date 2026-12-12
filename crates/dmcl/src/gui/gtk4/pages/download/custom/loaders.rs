//! 加载器下拉的静态定义、运行时槽位与初始化。

use relm4::prelude::*;

use dmcl_install::LoaderKind;
use dmcl_mcmeta::source::McMetaSource;
use dmcl_mirror::Source;

use crate::gui::gtk4::pages::download::common::version_select::{
    fetcher, KindChip, VersionItem, VersionSelect, VersionSelectInit,
};

use super::versions::{fabric_items, forge_items, neoforge_items, optifine_items};

/// 加载器下拉表（也是页面上的显示顺序）。
pub(crate) const LOADER_KINDS: &[LoaderKind] = &[
    LoaderKind::Forge,
    LoaderKind::Fabric,
    LoaderKind::NeoForge,
    LoaderKind::OptiFine,
];

/// 一个加载器下拉 + 它当前的选择。
pub(crate) struct LoaderSlot {
    pub(crate) kind: LoaderKind,
    pub(crate) select: Controller<VersionSelect>,
    pub(crate) selection: Option<VersionItem>,
}

/// 加载器下拉的 Init（取数器捕获下载源，按上下文取列表）。
pub(crate) fn loader_init(
    kind: LoaderKind,
    source: Source,
    initially_visible: bool,
) -> VersionSelectInit {
    match kind {
        // Forge：列表新→旧；推荐版本来自 `branch == "recommended"`。
        // 类别 chips 留给后续（TODO）。
        LoaderKind::Forge => VersionSelectInit {
            title: format!("{} 版本", kind.display_name()),
            fetch: fetcher(move |context: &str| {
                let source = source.clone();
                let context = context.to_string();
                async move {
                    let entries = source.fetch_forge_versions(&context).await?;
                    Ok(forge_items(entries))
                }
            }),
            chips: Vec::new(),
            show_search: false,
            allow_none: true,
            initially_expanded: false,
            initially_visible,
        },
        // Fabric：不区分版本类型；第一条「最新版本」，第一条 stable「推荐版本」。
        LoaderKind::Fabric => VersionSelectInit {
            title: format!("{} 版本", kind.display_name()),
            fetch: fetcher(move |context: &str| {
                let source = source.clone();
                let context = context.to_string();
                async move {
                    let entries = source.fetch_fabric_loaders(&context).await?;
                    Ok(fabric_items(entries))
                }
            }),
            chips: Vec::new(),
            show_search: false,
            allow_none: true,
            initially_expanded: false,
            initially_visible,
        },
        // NeoForge：只有 1.20.1 之后的版本，空列表是常态（Empty 状态）。
        LoaderKind::NeoForge => VersionSelectInit {
            title: format!("{} 版本", kind.display_name()),
            fetch: fetcher(move |context: &str| {
                let source = source.clone();
                let context = context.to_string();
                async move {
                    let entries = source.fetch_neoforge_versions(&context).await?;
                    Ok(neoforge_items(entries))
                }
            }),
            chips: Vec::new(),
            show_search: false,
            allow_none: true,
            initially_expanded: false,
            initially_visible,
        },
        // OptiFine：稳定版 / 预览版都可以选，最新两种各自置顶。
        LoaderKind::OptiFine => VersionSelectInit {
            title: format!("{} 版本", kind.display_name()),
            fetch: fetcher(move |context: &str| {
                let source = source.clone();
                let context = context.to_string();
                async move {
                    let entries = source.fetch_optifine_versions(&context).await?;
                    Ok(optifine_items(entries))
                }
            }),
            chips: vec![
                KindChip::new("stable", "稳定版", true),
                KindChip::new("preview", "预览版", true),
            ],
            show_search: false,
            allow_none: true,
            initially_expanded: false,
            initially_visible,
        },
    }
}
