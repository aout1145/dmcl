//! 加载器下拉、中文输入补丁的开关 / 版本列表、运行时槽位与初始化。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_install::lwjgl2_ime_fix::PATCH_VERSION;
use dmcl_install::LoaderKind;
use dmcl_mcmeta::source::McMetaSource;
use dmcl_mirror::Source;

use crate::gui::gtk4::pages::download::common::version_select::{
    fetcher, KindChip, SelectAvailability, SelectIn, VersionItem, VersionSelect, VersionSelectInit,
};

use super::versions::{fabric_items, forge_items, neoforge_items, optifine_items};

/// 加载器表（也是页面上的显示顺序）。
pub(crate) const LOADER_KINDS: &[LoaderKind] = &[
    LoaderKind::Forge,
    LoaderKind::Fabric,
    LoaderKind::NeoForge,
    LoaderKind::OptiFine,
    LoaderKind::Lwjgl2ImeFix,
];

/// 下载页里中文输入补丁用开关：打开时给安装器内置的补丁版本。
pub(crate) fn inputfix_selection(active: bool) -> Option<VersionItem> {
    active.then(|| VersionItem {
        id: PATCH_VERSION.to_string(),
        label: PATCH_VERSION.to_string(),
        kind: String::new(),
        badges: Vec::new(),
        detail: None,
    })
}

/// 一行加载器：普通加载器与实例设置里的中文输入补丁用下拉，下载页的中文输入补丁用开关。
pub(crate) enum LoaderRow {
    Select {
        select: Controller<VersionSelect>,
        selection: Option<VersionItem>,
    },
    Switch {
        row: adw::SwitchRow,
    },
}

/// 一个加载器行 + 它当前的选择。
pub(crate) struct LoaderSlot {
    pub(crate) kind: LoaderKind,
    row: LoaderRow,
}

impl LoaderSlot {
    pub(crate) fn select(kind: LoaderKind, select: Controller<VersionSelect>) -> Self {
        Self {
            kind,
            row: LoaderRow::Select {
                select,
                selection: None,
            },
        }
    }

    pub(crate) fn switch(kind: LoaderKind, on_toggle: impl Fn(bool) + 'static) -> Self {
        let row = adw::SwitchRow::builder()
            .title(kind.display_name())
            .subtitle(switch_subtitle(false))
            .build();
        row.connect_active_notify(move |row| {
            row.set_subtitle(&switch_subtitle(row.is_active()));
            on_toggle(row.is_active());
        });
        Self {
            kind,
            row: LoaderRow::Switch { row },
        }
    }

    pub(crate) fn widget(&self) -> gtk::Widget {
        match &self.row {
            LoaderRow::Select { select, .. } => select.widget().clone().upcast(),
            LoaderRow::Switch { row } => row.clone().upcast(),
        }
    }

    pub(crate) fn selection(&self) -> Option<VersionItem> {
        match &self.row {
            LoaderRow::Select { selection, .. } => selection.clone(),
            LoaderRow::Switch { row } => inputfix_selection(row.is_active()),
        }
    }

    /// 外部给定的选择（打开实例设置页时展示已安装的加载器）。
    pub(crate) fn set_selection(&mut self, item: Option<VersionItem>) {
        match &mut self.row {
            LoaderRow::Select { select, selection } => {
                *selection = item.clone();
                let _ = select.sender().send(SelectIn::SetInitialSelection(item));
            }
            LoaderRow::Switch { row } => {
                if row.is_active() != item.is_some() {
                    row.set_active(item.is_some());
                }
            }
        }
    }

    /// 记下用户在本行的选择；控件自己的状态已经变了，这里只同步槽位。
    pub(crate) fn update_selection(&mut self, item: Option<VersionItem>) {
        match &mut self.row {
            LoaderRow::Select { selection, .. } => *selection = item,
            LoaderRow::Switch { .. } => {}
        }
    }

    /// 页面判定当前选择失效时调用，不改变行的可用性。
    pub(crate) fn clear_selection(&mut self) {
        match &mut self.row {
            LoaderRow::Select { selection, .. } => *selection = None,
            LoaderRow::Switch { row } => {
                if row.is_active() {
                    row.set_active(false);
                }
            }
        }
    }

    /// 冲突时由其它行调用：下拉收到 `Deselect`（会回一条空选择），开关直接关掉。
    pub(crate) fn deselect(&mut self) {
        match &mut self.row {
            LoaderRow::Select { select, .. } => {
                let _ = select.sender().send(SelectIn::Deselect);
            }
            LoaderRow::Switch { row } => row.set_active(false),
        }
    }

    pub(crate) fn set_availability(&self, availability: SelectAvailability) {
        match &self.row {
            LoaderRow::Select { select, .. } => {
                let _ = select
                    .sender()
                    .send(SelectIn::SetAvailability(availability));
            }
            LoaderRow::Switch { row } => match availability {
                SelectAvailability::Shown => {
                    row.set_visible(true);
                    row.set_sensitive(true);
                    row.set_subtitle(&switch_subtitle(row.is_active()));
                }
                SelectAvailability::Unavailable(reason) => {
                    row.set_visible(true);
                    row.set_sensitive(false);
                    row.set_subtitle(&reason);
                }
                SelectAvailability::Hidden => row.set_visible(false),
            },
        }
    }

    pub(crate) fn set_conflict(&self, conflict: Option<String>) {
        if let LoaderRow::Select { select, .. } = &self.row {
            let _ = select.sender().send(SelectIn::SetConflict(conflict));
        }
    }

    pub(crate) fn set_context(&self, context: Option<String>) {
        if let LoaderRow::Select { select, .. } = &self.row {
            let _ = select.sender().send(SelectIn::SetContext(context));
        }
    }
}

/// 开关行的副标题：关着时「不安装」，开着时显示内置的 lwjgl2-ime-fix 版本。
fn switch_subtitle(active: bool) -> String {
    if active {
        PATCH_VERSION.to_string()
    } else {
        "不安装".to_string()
    }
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
        // 中文输入补丁只有启动器内置的一个版本：列表就一条，够实例设置页改版本。
        LoaderKind::Lwjgl2ImeFix => VersionSelectInit {
            title: format!("{} 版本", kind.display_name()),
            fetch: fetcher(|_| async {
                Ok(vec![VersionItem {
                    id: PATCH_VERSION.to_string(),
                    label: PATCH_VERSION.to_string(),
                    kind: String::new(),
                    badges: Vec::new(),
                    detail: None,
                }])
            }),
            chips: Vec::new(),
            show_search: false,
            allow_none: true,
            initially_expanded: false,
            initially_visible,
        },
    }
}
