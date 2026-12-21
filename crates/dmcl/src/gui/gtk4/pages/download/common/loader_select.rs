//! 加载器选择器：安装页与实例设置页共用的加载器行。
//!
//! 每个 [`LoaderKind`] 一行 [`VersionSelect`]，取数与 `VersionItem` 适配在这里完成；
//! 页面只负责设置 MC 上下文与行可用性、收集选择，并通过回调接收选择变化。互斥冲突在
//! 内部按 [`LoaderKind::conflicts_with`] 计算：冲突行禁用并显示对方名字。

use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use dmcl_install::{LoaderAvailability, LoaderKind};
use dmcl_mcmeta::forge::ForgePromotions;
use dmcl_mcmeta::source::McMetaSource;
use dmcl_mirror::Source;

use super::version_select::{
    Badge, KindChip, SelectAvailability, SelectIn, SelectOut, VersionItem, VersionSelect,
    VersionSelectInit, fetcher,
};

/// 加载器表（也是页面上的显示顺序）。
pub(crate) const LOADER_KINDS: &[LoaderKind] = &[
    LoaderKind::Forge,
    LoaderKind::Fabric,
    LoaderKind::NeoForge,
    LoaderKind::OptiFine,
];

/// 当前 Minecraft 版本：id 作为加载器取数上下文，发布时间用于判断加载器可用性。
pub(crate) struct LoaderMcContext {
    pub(crate) mc_version: String,
    pub(crate) release_time: Option<String>,
}

/// 一组加载器行 + 它当前的选择。
pub(crate) struct LoaderSelector {
    slots: Vec<LoaderSlot>,
    /// 当前取数上下文（MC 版本 id），用来识别换版本后需要清掉的旧选择。
    mc_version: Option<String>,
}

struct LoaderSlot {
    kind: LoaderKind,
    select: Controller<VersionSelect>,
    selection: Option<VersionItem>,
}

impl LoaderSelector {
    /// 按加载器表创建所有行；`on_change` 在用户改变某一行选择时收到 `(kind, item)`。
    pub(crate) fn new<F>(source: Source, on_change: F) -> Self
    where
        F: Fn(LoaderKind, Option<VersionItem>) + Clone + 'static,
    {
        let slots = LOADER_KINDS
            .iter()
            .map(|&kind| {
                let select = VersionSelect::builder()
                    .launch(loader_init(kind, source.clone()))
                    .connect_receiver({
                        let on_change = on_change.clone();
                        move |_, out| {
                            let SelectOut::Changed(item) = out;
                            on_change(kind, item);
                        }
                    });
                LoaderSlot {
                    kind,
                    select,
                    selection: None,
                }
            })
            .collect();
        Self {
            slots,
            mc_version: None,
        }
    }

    /// 应用当前 Minecraft 版本：重新计算每行加载器的可用性与取数上下文。
    ///
    /// 没选 MC 版本、或版本清单里没有发布时间时全部隐藏；加载器本身不支持的隐藏，
    /// 支持但不能自动安装的保留行并置灰，能自动安装的行才给取数上下文。上下文变化时
    /// 清掉旧选择。
    pub(crate) fn set_minecraft(&mut self, mc: Option<LoaderMcContext>) {
        let mc_version = mc.as_ref().map(|mc| mc.mc_version.clone());
        if self.mc_version != mc_version {
            self.mc_version = mc_version;
            for slot in &mut self.slots {
                slot.selection = None;
            }
            self.refresh_conflicts();
        }
        for &kind in LOADER_KINDS {
            let (availability, context) = match &mc {
                Some(mc) => match mc
                    .release_time
                    .as_deref()
                    .map(|date| kind.availability(date))
                {
                    Some(LoaderAvailability::Auto) => {
                        (SelectAvailability::Shown, Some(mc.mc_version.clone()))
                    }
                    Some(LoaderAvailability::ManualOnly) => (
                        SelectAvailability::Unavailable("该版本不支持自动安装".to_string()),
                        None,
                    ),
                    _ => (SelectAvailability::Hidden, None),
                },
                None => (SelectAvailability::Hidden, None),
            };
            self.set_availability(kind, availability);
            self.set_context(kind, context);
        }
    }

    /// 各行控件，按 [`LOADER_KINDS`] 的顺序交给页面放进自己的容器。
    pub(crate) fn widgets(&self) -> impl Iterator<Item = gtk::Widget> + '_ {
        self.slots
            .iter()
            .map(|slot| slot.select.widget().clone().upcast())
    }

    /// 当前选中的加载器（含安装 id 与展示文案），按 [`LOADER_KINDS`] 顺序。
    pub(crate) fn selected(&self) -> Vec<(LoaderKind, VersionItem)> {
        self.slots
            .iter()
            .filter_map(|slot| slot.selection.clone().map(|item| (slot.kind, item)))
            .collect()
    }

    /// 用户选择了某一行；同步本地状态并刷新互斥提示。
    pub(crate) fn update_selection(&mut self, kind: LoaderKind, item: Option<VersionItem>) {
        self.slot_mut(kind).selection = item;
        self.refresh_conflicts();
    }

    /// 外部给定当前选择（实例设置页展示已安装的加载器）。
    pub(crate) fn set_selection(&mut self, kind: LoaderKind, item: Option<VersionItem>) {
        {
            let slot = self.slot_mut(kind);
            slot.selection = item.clone();
            let _ = slot
                .select
                .sender()
                .send(SelectIn::SetInitialSelection(item));
        }
        self.refresh_conflicts();
    }

    /// 设置某一行的可用性；不可用或隐藏时同时清掉本地选择。
    fn set_availability(&mut self, kind: LoaderKind, availability: SelectAvailability) {
        {
            let slot = self.slot_mut(kind);
            if !matches!(availability, SelectAvailability::Shown) {
                slot.selection = None;
            }
            let _ = slot
                .select
                .sender()
                .send(SelectIn::SetAvailability(availability));
        }
        self.refresh_conflicts();
    }

    /// 设置某一行的取数上下文。
    fn set_context(&self, kind: LoaderKind, context: Option<String>) {
        let _ = self
            .slot(kind)
            .select
            .sender()
            .send(SelectIn::SetContext(context));
    }

    fn refresh_conflicts(&self) {
        for (index, slot) in self.slots.iter().enumerate() {
            let conflict = self
                .slots
                .iter()
                .enumerate()
                .find_map(|(other_index, other)| {
                    (other_index != index
                        && other.selection.is_some()
                        && slot.kind.conflicts_with(other.kind))
                    .then(|| other.kind.display_name().to_string())
                });
            let _ = slot.select.sender().send(SelectIn::SetConflict(conflict));
        }
    }

    fn slot(&self, kind: LoaderKind) -> &LoaderSlot {
        self.slots
            .iter()
            .find(|slot| slot.kind == kind)
            .expect("加载器一定来自 LOADER_KINDS")
    }

    fn slot_mut(&mut self, kind: LoaderKind) -> &mut LoaderSlot {
        self.slots
            .iter_mut()
            .find(|slot| slot.kind == kind)
            .expect("加载器一定来自 LOADER_KINDS")
    }
}

/// 加载器下拉的 Init（取数器捕获下载源，按上下文取列表；行初始隐藏，由 MC 上下文决定）。
fn loader_init(kind: LoaderKind, source: Source) -> VersionSelectInit {
    match kind {
        // Forge：列表新→旧；最新 / 推荐徽标来自官方 promotions，并与列表并行取。
        LoaderKind::Forge => VersionSelectInit {
            title: format!("{} 版本", kind.display_name()),
            fetch: fetcher(move |context: &str| {
                let source = source.clone();
                let context = context.to_string();
                async move {
                    let (entries, promotions) = tokio::join!(
                        source.fetch_forge_versions(&context),
                        source.fetch_forge_promotions(),
                    );
                    let entries = entries?;
                    let promotions = promotions.ok();
                    Ok(forge_items(entries, promotions.as_ref(), &context))
                }
            }),
            chips: Vec::new(),
            show_search: true,
            allow_none: true,
            initially_expanded: false,
            initially_visible: false,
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
            show_search: true,
            allow_none: true,
            initially_expanded: false,
            initially_visible: false,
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
            show_search: true,
            allow_none: true,
            initially_expanded: false,
            initially_visible: false,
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
            show_search: true,
            allow_none: true,
            initially_expanded: false,
            initially_visible: false,
        },
    }
}

/// Forge 列表 → 条目：官方 promotions 的 `latest` / `recommended` 各给一个置顶徽标。
///
/// 展示与自动命名用 `version` 字段（如 `47.2.0`）；安装 id 仍是 `full_name`
/// （如 `1.20.1-47.2.0`）。没有 promotions（或没有对应通道）时回退为第一条
/// 「最新版本」、`branch == "recommended"` 的「推荐版本」。
fn forge_items(
    entries: Vec<dmcl_mcmeta::forge::ForgeVersionEntry>,
    promotions: Option<&ForgePromotions>,
    mc_version: &str,
) -> Vec<VersionItem> {
    let promotion_index = |version: Option<&str>| {
        version.and_then(|version| entries.iter().position(|entry| entry.version == version))
    };
    let latest_index = promotion_index(promotions.and_then(|p| p.latest(mc_version)))
        .or_else(|| (!entries.is_empty()).then_some(0));
    let recommended_index = promotion_index(promotions.and_then(|p| p.recommended(mc_version)))
        .or_else(|| {
            entries
                .iter()
                .position(|entry| entry.branch.as_deref() == Some("recommended"))
        });

    entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut badges = Vec::new();
            if latest_index == Some(index) {
                badges.push(Badge::new("latest", "最新版本"));
            }
            if recommended_index == Some(index) {
                badges.push(Badge::new("recommended", "推荐版本"));
            }
            let release_time = entry
                .modified
                .as_deref()
                .map(|time| time.chars().take(10).collect());
            VersionItem {
                id: entry.full_name(),
                label: entry.version,
                kind: String::new(),
                badges,
                release_time,
                note: None,
            }
        })
        .collect()
}

/// Fabric 列表 → 条目：第一条「最新版本」，第一条 stable「推荐版本」；不区分类型。
fn fabric_items(entries: Vec<dmcl_mcmeta::fabric::FabricLoaderEntry>) -> Vec<VersionItem> {
    let first_stable = entries
        .iter()
        .position(|entry| entry.loader.stable == Some(true));

    entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut badges = Vec::new();
            if index == 0 {
                badges.push(Badge::new("latest", "最新版本"));
            }
            if first_stable == Some(index) {
                badges.push(Badge::new("stable", "推荐版本"));
            }
            VersionItem {
                id: entry.loader.version.clone(),
                label: entry.loader.version,
                kind: String::new(),
                badges,
                release_time: None,
                note: None,
            }
        })
        .collect()
}

/// NeoForge 列表 → 条目：第一条「最新版本」（已按版本号新→旧排序）。
fn neoforge_items(entries: Vec<dmcl_mcmeta::neoforge::NeoForgeListEntry>) -> Vec<VersionItem> {
    entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| VersionItem {
            id: entry.version.clone(),
            label: entry.version,
            kind: String::new(),
            badges: if index == 0 {
                vec![Badge::new("latest", "最新版本")]
            } else {
                Vec::new()
            },
            release_time: None,
            note: None,
        })
        .collect()
}

/// OptiFine 列表 → 条目：最新稳定版、最新预览版各给一个置顶徽标。
fn optifine_items(entries: Vec<dmcl_mcmeta::optifine::OptiFineVersionEntry>) -> Vec<VersionItem> {
    let latest_stable = entries
        .iter()
        .find(|entry| !entry.is_preview())
        .map(dmcl_mcmeta::optifine::OptiFineVersionEntry::version);
    let latest_preview = entries
        .iter()
        .find(|entry| entry.is_preview())
        .map(dmcl_mcmeta::optifine::OptiFineVersionEntry::version);

    entries
        .into_iter()
        .map(|entry| {
            let version = entry.version();
            let mut badges = Vec::new();
            if latest_stable.as_deref() == Some(version.as_str()) {
                badges.push(Badge::new("latest-stable", "最新稳定版"));
            }
            if latest_preview.as_deref() == Some(version.as_str()) {
                badges.push(Badge::new("latest-preview", "最新预览版"));
            }
            VersionItem {
                id: version.clone(),
                label: version,
                kind: if entry.is_preview() {
                    "preview".to_string()
                } else {
                    "stable".to_string()
                },
                badges,
                release_time: None,
                note: optifine_forge_note(entry.forge),
            }
        })
        .collect()
}

/// OptiFine 的 `forge` 字段形如 `Forge 52.0.16` 或 `Forge N/A`；不可用时返回 `None`。
fn optifine_forge_note(forge: Option<String>) -> Option<String> {
    let value = forge?.trim().to_string();
    if value.is_empty() || value == "N/A" || value.ends_with(" N/A") {
        None
    } else {
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::fabric::{FabricLoader, FabricLoaderEntry};
    use dmcl_mcmeta::forge::ForgeVersionEntry;
    use dmcl_mcmeta::neoforge::NeoForgeListEntry;
    use dmcl_mcmeta::optifine::OptiFineVersionEntry;

    fn labels(item: &VersionItem) -> Vec<&str> {
        item.badges
            .iter()
            .map(|badge| badge.label.as_str())
            .collect()
    }

    #[test]
    fn forge_items_badge_first_and_recommended_without_promotions() {
        let entries = vec![
            ForgeVersionEntry {
                mcversion: "1.20.1".to_string(),
                version: "47.2.0".to_string(),
                build: 3,
                ..Default::default()
            },
            ForgeVersionEntry {
                mcversion: "1.20.1".to_string(),
                version: "47.1.0".to_string(),
                branch: Some("recommended".to_string()),
                build: 2,
                modified: Some("2024-08-09T19:48:08.000Z".to_string()),
                ..Default::default()
            },
        ];

        let items = forge_items(entries, None, "1.20.1");
        // 安装 id 仍是 full_name；展示与自动命名用 version 字段。
        assert_eq!(items[0].id, "1.20.1-47.2.0");
        assert_eq!(items[0].label, "47.2.0");
        assert_eq!(labels(&items[0]), vec!["最新版本"]);
        assert_eq!(items[0].release_time, None);
        assert_eq!(labels(&items[1]), vec!["推荐版本"]);
        assert_eq!(items[1].id, "1.20.1-47.1.0-recommended");
        assert_eq!(items[1].label, "47.1.0");
        // 右侧小字取 modified 的日期部分；构建号不再展示。
        assert_eq!(items[1].release_time.as_deref(), Some("2024-08-09"));
        assert_eq!(items[1].note, None);
    }

    fn promotions(json: &str) -> ForgePromotions {
        serde_json::from_str(json).unwrap()
    }

    fn forge_entries() -> Vec<ForgeVersionEntry> {
        vec![
            ForgeVersionEntry {
                mcversion: "1.12.2".to_string(),
                version: "14.23.5.2864".to_string(),
                build: 4,
                ..Default::default()
            },
            ForgeVersionEntry {
                mcversion: "1.12.2".to_string(),
                version: "14.23.5.2859".to_string(),
                build: 3,
                ..Default::default()
            },
            ForgeVersionEntry {
                mcversion: "1.12.2".to_string(),
                version: "14.23.5.2855".to_string(),
                build: 2,
                ..Default::default()
            },
        ]
    }

    #[test]
    fn forge_items_badge_latest_and_recommended_promotions() {
        let promos = promotions(
            r#"{"promos":{
                "1.12.2-latest":"14.23.5.2864",
                "1.12.2-recommended":"14.23.5.2859"
            }}"#,
        );
        let items = forge_items(forge_entries(), Some(&promos), "1.12.2");

        assert_eq!(labels(&items[0]), vec!["最新版本"]);
        assert_eq!(labels(&items[1]), vec!["推荐版本"]);
        assert!(items[2].badges.is_empty());
        // 徽标按版本号匹配，不依赖条目所在位置。
        assert_eq!(items[0].id, "1.12.2-14.23.5.2864");
        assert_eq!(items[1].id, "1.12.2-14.23.5.2859");
    }

    #[test]
    fn forge_items_allow_latest_and_recommended_on_the_same_entry() {
        let promos = promotions(
            r#"{"promos":{
                "1.20.1-latest":"47.4.32",
                "1.20.1-recommended":"47.4.32"
            }}"#,
        );
        let entries = vec![ForgeVersionEntry {
            mcversion: "1.20.1".to_string(),
            version: "47.4.32".to_string(),
            build: 1,
            ..Default::default()
        }];
        let items = forge_items(entries, Some(&promos), "1.20.1");

        assert_eq!(labels(&items[0]), vec!["最新版本", "推荐版本"]);
    }

    #[test]
    fn forge_items_fall_back_when_promotions_miss_the_minecraft_version() {
        let promos = promotions(r#"{"promos":{"1.20.1-recommended":"47.2.0"}}"#);
        let entries = vec![
            ForgeVersionEntry {
                mcversion: "1.21.1".to_string(),
                version: "52.1.0".to_string(),
                build: 2,
                ..Default::default()
            },
            ForgeVersionEntry {
                mcversion: "1.21.1".to_string(),
                version: "52.0.1".to_string(),
                branch: Some("recommended".to_string()),
                build: 1,
                ..Default::default()
            },
        ];
        let items = forge_items(entries, Some(&promos), "1.21.1");

        assert_eq!(labels(&items[0]), vec!["最新版本"]);
        assert_eq!(labels(&items[1]), vec!["推荐版本"]);
    }

    fn fabric_entry(version: &str, stable: bool) -> FabricLoaderEntry {
        FabricLoaderEntry {
            loader: FabricLoader {
                version: version.to_string(),
                stable: Some(stable),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn fabric_items_badge_first_and_first_stable() {
        let items = fabric_items(vec![
            fabric_entry("0.16.0", false),
            fabric_entry("0.15.11", true),
            fabric_entry("0.15.10", true),
        ]);

        // 第一条拿「最新版本」，第一条 stable 拿「推荐版本」；两者可以不是同一条。
        assert_eq!(labels(&items[0]), vec!["最新版本"]);
        assert_eq!(labels(&items[1]), vec!["推荐版本"]);
        assert!(items[2].badges.is_empty());
        // 加载器列表不区分版本类型，类型列留空。
        assert!(items.iter().all(|item| item.kind.is_empty()));
    }

    #[test]
    fn fabric_items_can_carry_both_badges_on_the_first_entry() {
        let items = fabric_items(vec![fabric_entry("0.16.0", true)]);
        assert_eq!(labels(&items[0]), vec!["最新版本", "推荐版本"]);
    }

    #[test]
    fn fabric_items_without_stable_only_badge_the_first() {
        let items = fabric_items(vec![
            fabric_entry("0.16.0", false),
            fabric_entry("0.15.0", false),
        ]);

        assert_eq!(labels(&items[0]), vec!["最新版本"]);
        assert!(items[1].badges.is_empty());
    }

    #[test]
    fn neoforge_items_badge_only_the_first() {
        let items = neoforge_items(vec![
            NeoForgeListEntry {
                version: "21.1.80".to_string(),
                ..Default::default()
            },
            NeoForgeListEntry {
                version: "21.1.79".to_string(),
                ..Default::default()
            },
        ]);

        assert_eq!(labels(&items[0]), vec!["最新版本"]);
        assert!(items[1].badges.is_empty());
    }

    fn optifine_entry(kind: &str, patch: &str, filename: &str) -> OptiFineVersionEntry {
        OptiFineVersionEntry {
            mcversion: "1.19".to_string(),
            kind: kind.to_string(),
            patch: patch.to_string(),
            filename: filename.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn optifine_items_badge_latest_stable_and_preview() {
        let mut stable = optifine_entry("HD_U", "H9", "OptiFine_1.19_HD_U_H9.jar");
        stable.forge = Some("Forge 52.0.16".to_string());
        let mut preview =
            optifine_entry("HD_U_H9", "pre2", "preview_OptiFine_1.19_HD_U_H9_pre2.jar");
        preview.forge = Some("Forge N/A".to_string());
        let items = optifine_items(vec![
            stable,
            preview,
            optifine_entry("HD_U", "H8", "OptiFine_1.19_HD_U_H8.jar"),
        ]);

        assert_eq!(items[0].id, "HD_U_H9");
        assert_eq!(items[0].kind, "stable");
        assert_eq!(labels(&items[0]), vec!["最新稳定版"]);
        assert_eq!(items[0].note.as_deref(), Some("Forge 52.0.16"));

        assert_eq!(items[1].id, "HD_U_H9_pre2");
        assert_eq!(items[1].kind, "preview");
        assert_eq!(labels(&items[1]), vec!["最新预览版"]);
        // N/A 不显示。
        assert_eq!(items[1].note, None);

        // 旧稳定版不再带徽标。
        assert!(items[2].badges.is_empty());
        assert_eq!(items[2].note, None);
    }
}
