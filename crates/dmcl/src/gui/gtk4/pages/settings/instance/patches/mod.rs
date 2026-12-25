//! 实例「调整」的待应用补丁状态与补丁对话框。
//!
//! [`PatchEditor`] 是待应用的补丁状态：按应用顺序列出 Minecraft 快照、加载器 patch、
//! 内置补丁与用户 JSON 补丁；页面改加载器选择时同步更新加载器行，保留其余补丁的
//! 顺序。[`PatchesDialog`] 是模态对话框，编辑页面的副本，不在窗口里应用——关闭时交回，
//! 由「调整」分组统一应用加载器与补丁。
//!
//! 第一行 Minecraft 固定不可拖动；其余行通过 [`drag_list`] 调整顺序，补丁间依赖只约束
//! 相对先后，违反依赖顺序的拖动会被忽略；导入或启用会破坏依赖顺序的补丁时拒绝并提示。

mod dialog;

use std::collections::HashSet;

use dmcl_install::{
    BuiltinPatch, LoaderKind, PatchRequest, builtin_patch, builtin_patches, is_reserved_patch_id,
};
use dmcl_mcpatch::VersionJsonPatch;

use crate::gui::gtk4::pages::download::common::version_select::VersionItem;
use crate::gui::gtk4::pages::settings::common::drag_list;

use super::loaders::{PatchState, ui_version};

pub(crate) use dialog::{PatchesDialog, PatchesDialogInit};

/// 补丁编辑器里的一项。
#[derive(Debug, Clone)]
enum PatchItem {
    Loader {
        kind: LoaderKind,
        /// 安装请求里的版本（OptiFine 不带 Minecraft 前缀）。
        request_version: String,
        /// 展示名称（来自 patch 的 `name`）。
        title: String,
        /// 版本号。
        version: String,
    },
    Builtin {
        patch: &'static BuiltinPatch,
        enabled: bool,
    },
    User {
        patch: Box<VersionJsonPatch>,
    },
}

impl PatchItem {
    fn key(&self) -> &str {
        match self {
            Self::Loader { kind, .. } => kind.as_str(),
            Self::Builtin { patch, .. } => patch.id,
            Self::User { patch } => &patch.id,
        }
    }

    fn enabled(&self) -> bool {
        match self {
            Self::Loader { .. } | Self::User { .. } => true,
            Self::Builtin { enabled, .. } => *enabled,
        }
    }

    fn title(&self) -> &str {
        match self {
            Self::Loader { title, .. } => title,
            Self::Builtin { patch, .. } => patch.name,
            Self::User { patch } => {
                if patch.name.trim().is_empty() {
                    &patch.id
                } else {
                    &patch.name
                }
            }
        }
    }

    fn version(&self) -> Option<&str> {
        match self {
            Self::Loader { version, .. } => Some(version),
            Self::Builtin { patch, .. } => Some(patch.version),
            Self::User { patch } => (!patch.version.trim().is_empty()).then_some(&patch.version),
        }
    }

    fn subtitle(&self) -> String {
        match self {
            Self::Loader { .. } => "加载器".to_string(),
            Self::Builtin { patch, .. } => patch.description.to_string(),
            Self::User { patch } => {
                if patch.name == patch.id {
                    "自定义补丁".to_string()
                } else {
                    format!("自定义补丁 · {}", patch.id)
                }
            }
        }
    }

    fn action(&self) -> RowAction {
        match self {
            Self::Loader { .. } => RowAction::Loader,
            Self::Builtin { enabled, .. } => RowAction::Builtin { enabled: *enabled },
            Self::User { .. } => RowAction::User,
        }
    }

    /// 这一项对应的更新请求；未启用的内置补丁不参与应用。
    fn request(&self) -> Option<PatchRequest> {
        match self {
            Self::Loader {
                kind,
                request_version,
                ..
            } => Some(PatchRequest::Loader(dmcl_install::LoaderRequest {
                kind: *kind,
                version: request_version.clone(),
            })),
            Self::Builtin {
                patch,
                enabled: true,
            } => Some(PatchRequest::Builtin(patch)),
            Self::Builtin { enabled: false, .. } => None,
            Self::User { patch } => Some(PatchRequest::Patch(patch.clone())),
        }
    }

    /// 这一项声明依赖的其他补丁 id；只关心补丁间依赖。
    fn dependency_ids(&self, has_forge: bool) -> Vec<String> {
        let requirements = match self {
            Self::Loader { kind, .. } => kind.applicability_requirements(has_forge),
            Self::Builtin { patch, .. } => patch.requirements(),
            Self::User { patch } => patch.requires.clone(),
        };
        requirements
            .into_iter()
            .filter_map(|requirement| requirement.patch_id().map(str::to_string))
            .collect()
    }
}

/// 列表行尾的动作控件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowAction {
    Loader,
    Builtin { enabled: bool },
    User,
}

impl RowAction {
    fn has_switch(self) -> bool {
        matches!(self, Self::Builtin { .. })
    }

    fn enabled(self) -> bool {
        matches!(self, Self::Builtin { enabled: true })
    }
}

/// 待应用到实例的补丁列表。
#[derive(Debug, Clone)]
pub(crate) struct PatchEditor {
    mc_version: String,
    /// 页面视角下的已保存补丁，用来判断改动与重置后的对照。
    saved_patches: Vec<VersionJsonPatch>,
    items: Vec<PatchItem>,
}

impl PatchEditor {
    pub(crate) fn new(state: &PatchState) -> Self {
        Self {
            mc_version: state.mc_version.clone(),
            saved_patches: retained_patches(state),
            items: build_items(state),
        }
    }

    pub(crate) fn is_dirty(&self) -> bool {
        is_dirty(&self.items, &self.saved_patches, &self.mc_version)
    }

    fn mc_version(&self) -> &str {
        &self.mc_version
    }

    /// 同步主页面的加载器选择：换版本保留原位置，取消选择移除该行，新增加载器插到
    /// 现有加载器之后（会破坏依赖顺序时放在首个依赖者之前）。
    pub(crate) fn sync_loaders(&mut self, loaders: &[(LoaderKind, VersionItem)]) {
        self.items.retain(|item| match item {
            PatchItem::Loader { kind, .. } => loaders.iter().any(|(selected, _)| selected == kind),
            _ => true,
        });
        for (kind, item) in loaders {
            if let Some(PatchItem::Loader {
                request_version,
                version,
                ..
            }) = self
                .items
                .iter_mut()
                .find(|row| matches!(row, PatchItem::Loader { kind: k, .. } if k == kind))
            {
                *request_version = item.id.clone();
                *version = item.label.clone();
            }
        }

        let has_forge = loaders.iter().any(|(kind, _)| *kind == LoaderKind::Forge);
        for (kind, item) in loaders {
            if self
                .items
                .iter()
                .any(|row| matches!(row, PatchItem::Loader { kind: k, .. } if k == kind))
            {
                continue;
            }
            let dependent_at = self.items.iter().position(|row| {
                row.enabled()
                    && row
                        .dependency_ids(has_forge)
                        .iter()
                        .any(|dependency| dependency.eq_ignore_ascii_case(kind.as_str()))
            });
            let insert_at = dependent_at.unwrap_or_else(|| {
                self.items
                    .iter()
                    .rposition(|row| matches!(row, PatchItem::Loader { .. }))
                    .map_or(0, |index| index + 1)
            });
            self.items.insert(
                insert_at,
                PatchItem::Loader {
                    kind: *kind,
                    request_version: item.id.clone(),
                    title: kind.display_name().to_string(),
                    version: item.label.clone(),
                },
            );
        }
    }

    /// 当前启用的补丁按顺序对应的更新请求。
    pub(crate) fn requests(&self) -> Vec<PatchRequest> {
        self.items.iter().filter_map(PatchItem::request).collect()
    }

    fn move_item(&mut self, mv: drag_list::DragMove) {
        move_item(&mut self.items, mv);
    }

    fn toggle_builtin(&mut self, key: &str, enabled: bool) -> Result<(), String> {
        let Some(PatchItem::Builtin {
            patch,
            enabled: current,
        }) = self
            .items
            .iter_mut()
            .find(|item| item.key() == key && matches!(item, PatchItem::Builtin { .. }))
        else {
            return Ok(());
        };
        if *current == enabled {
            return Ok(());
        }
        let title = patch.name;
        *current = enabled;
        if !dependency_order_valid(&self.items) {
            if let Some(PatchItem::Builtin {
                enabled: current, ..
            }) = self
                .items
                .iter_mut()
                .find(|item| item.key() == key && matches!(item, PatchItem::Builtin { .. }))
            {
                *current = !enabled;
            }
            return Err(format!(
                "启用「{title}」会破坏补丁依赖顺序，请先调整补丁顺序。"
            ));
        }
        Ok(())
    }

    fn remove_user(&mut self, key: &str) {
        if let Some(index) = self
            .items
            .iter()
            .position(|item| matches!(item, PatchItem::User { .. }) && item.key() == key)
        {
            self.items.remove(index);
        }
    }

    fn add_user(&mut self, patch: VersionJsonPatch) -> Result<(), String> {
        add_user_patch(&mut self.items, patch)
    }
}

/// 从版本 JSON 读出的状态构造补丁列表；没出现在历史里的适用内置补丁显示为关闭，
/// 放在用户补丁之前。
fn build_items(state: &PatchState) -> Vec<PatchItem> {
    let mut items = Vec::new();
    let mut present_builtins = HashSet::new();
    for patch in &state.patches {
        if let Some(kind) = LoaderKind::from_patch_id(&patch.id) {
            let (request_version, version) = ui_version(kind, &state.mc_version, &patch.version);
            let title = if patch.name.trim().is_empty() {
                kind.display_name().to_string()
            } else {
                patch.name.clone()
            };
            items.push(PatchItem::Loader {
                kind,
                request_version,
                title,
                version,
            });
        } else if let Some(builtin) = builtin_patch(&patch.id) {
            if !builtin.applies_to_base(&state.base) {
                continue;
            }
            present_builtins.insert(builtin.id);
            items.push(PatchItem::Builtin {
                patch: builtin,
                enabled: true,
            });
        } else {
            items.push(PatchItem::User {
                patch: Box::new(patch.clone()),
            });
        }
    }

    let insert_at = items
        .iter()
        .position(|item| matches!(item, PatchItem::User { .. }))
        .unwrap_or(items.len());
    let missing: Vec<PatchItem> = builtin_patches()
        .iter()
        .filter(|builtin| {
            builtin.applies_to_base(&state.base) && !present_builtins.contains(builtin.id)
        })
        .map(|builtin| PatchItem::Builtin {
            patch: builtin,
            enabled: false,
        })
        .collect();
    for (offset, item) in missing.into_iter().enumerate() {
        items.insert(insert_at + offset, item);
    }
    items
}

/// 历史里不再适用的内置补丁：页面隐藏，应用时会从目标列表里移除。
fn is_removed_builtin(patch: &VersionJsonPatch, state: &PatchState) -> bool {
    builtin_patch(&patch.id).is_some_and(|builtin| !builtin.applies_to_base(&state.base))
}

/// 页面视角下的已保存补丁：隐藏不再适用的内置补丁，避免刚打开就显示为未应用。
fn retained_patches(state: &PatchState) -> Vec<VersionJsonPatch> {
    state
        .patches
        .iter()
        .filter(|patch| !is_removed_builtin(patch, state))
        .cloned()
        .collect()
}

fn matches_saved(item: &PatchItem, saved: &VersionJsonPatch, mc_version: &str) -> bool {
    match item {
        PatchItem::Loader {
            kind,
            request_version,
            ..
        } => {
            LoaderKind::from_patch_id(&saved.id) == Some(*kind)
                && ui_version(*kind, mc_version, &saved.version).0 == *request_version
        }
        PatchItem::Builtin { patch, .. } => saved.id.eq_ignore_ascii_case(patch.id),
        PatchItem::User { patch } => {
            saved.id == patch.id
                && serde_json::to_value(patch.as_ref()).ok() == serde_json::to_value(saved).ok()
        }
    }
}

fn is_dirty(items: &[PatchItem], saved_patches: &[VersionJsonPatch], mc_version: &str) -> bool {
    let enabled: Vec<&PatchItem> = items.iter().filter(|item| item.enabled()).collect();
    enabled.len() != saved_patches.len()
        || enabled
            .iter()
            .zip(saved_patches)
            .any(|(item, saved)| !matches_saved(item, saved, mc_version))
}

/// 当前启用补丁的顺序是否满足补丁间依赖：被依赖项必须排在依赖者之前。
fn dependency_order_valid(items: &[PatchItem]) -> bool {
    let has_forge = items.iter().any(|item| {
        item.enabled()
            && matches!(
                item,
                PatchItem::Loader {
                    kind: LoaderKind::Forge,
                    ..
                }
            )
    });
    let enabled: Vec<&PatchItem> = items.iter().filter(|item| item.enabled()).collect();
    for (position, item) in enabled.iter().enumerate() {
        for dependency in item.dependency_ids(has_forge) {
            let Some(target) = enabled
                .iter()
                .position(|other| other.key().eq_ignore_ascii_case(&dependency))
            else {
                continue;
            };
            if target >= position {
                return false;
            }
        }
    }
    true
}

fn move_item(items: &mut Vec<PatchItem>, mv: drag_list::DragMove) {
    let Some(from) = items.iter().position(|item| item.key() == mv.from) else {
        return;
    };
    let Some(target) = items.iter().position(|item| item.key() == mv.target) else {
        return;
    };
    let to = drag_list::moved_index(from, target, mv.after);
    if to == from {
        return;
    }
    let item = items.remove(from);
    items.insert(to, item);
    if !dependency_order_valid(items) {
        let item = items.remove(to);
        items.insert(from, item);
    }
}

fn add_user_patch(items: &mut Vec<PatchItem>, patch: VersionJsonPatch) -> Result<(), String> {
    if patch.id.trim().is_empty() {
        return Err("补丁缺少 id。".to_string());
    }
    if patch.name.trim().is_empty() {
        return Err("补丁缺少名称（name）。".to_string());
    }
    patch
        .validate_requirements()
        .map_err(|err| format!("{err:#}"))?;
    if is_reserved_patch_id(&patch.id) {
        return Err(format!("补丁 id「{}」是保留标识。", patch.id));
    }
    if items.iter().any(|item| item.key() == patch.id) {
        return Err(format!("已存在 id 为「{}」的补丁。", patch.id));
    }
    let id = patch.id.clone();
    items.push(PatchItem::User {
        patch: Box::new(patch),
    });
    if !dependency_order_valid(items) {
        items.pop();
        return Err(format!(
            "已有补丁依赖「{id}」，导入后必须排在其依赖者之前。"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::vanilla::VersionJson as VanillaJson;
    use serde_json::json;

    fn patch(value: serde_json::Value) -> VersionJsonPatch {
        serde_json::from_value(value).unwrap()
    }

    fn supported_state(patches: Vec<VersionJsonPatch>) -> PatchState {
        let base: VanillaJson = serde_json::from_value(json!({
            "id": "1.8.9",
            "releaseTime": "2015-12-09T10:00:00+00:00",
            "libraries": [{"name": "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"}]
        }))
        .unwrap();
        PatchState {
            mc_version: "1.8.9".to_string(),
            base,
            patches,
        }
    }

    fn version_item(id: &str, label: &str) -> VersionItem {
        VersionItem {
            id: id.to_string(),
            label: label.to_string(),
            kind: String::new(),
            badges: Vec::new(),
            release_time: None,
            note: None,
        }
    }

    #[test]
    fn enabled_ids_compare_applied_order() {
        let state = supported_state(vec![patch(json!({
            "id": "custom",
            "name": "Custom",
            "version": "1"
        }))]);
        let items = build_items(&state);
        let saved = vec![patch(json!({
            "id": "custom",
            "name": "Custom",
            "version": "1"
        }))];
        // 内置补丁默认关闭，不影响已应用列表。
        assert!(!is_dirty(&items, &saved, "1.8.9"));
        let saved_with_builtin = vec![
            patch(json!({
                "id": "lwjgl2-ime-fix",
                "name": "LWJGL2 IME Fix",
                "version": dmcl_install::lwjgl2_ime_fix::PATCH_VERSION
            })),
            saved[0].clone(),
        ];
        assert!(is_dirty(&items, &saved_with_builtin, "1.8.9"));

        // 同一个 id 的用户补丁内容变了也要算作未应用。
        let mut replacement = state.patches;
        replacement[0].name = "Changed".to_string();
        assert!(is_dirty(&items, &replacement, "1.8.9"));

        // 内置补丁版本落后不算页面上的未应用改动。
        let saved_builtin = vec![patch(json!({
            "id": "lwjgl2-ime-fix",
            "name": "LWJGL2 IME Fix",
            "version": "0.0.1"
        }))];
        let state = supported_state(saved_builtin.clone());
        let items = build_items(&state);
        assert!(items[0].enabled());
        assert!(!is_dirty(&items, &saved_builtin, "1.8.9"));
    }

    #[test]
    fn missing_builtins_are_disabled_and_placed_before_user_patches() {
        let state = supported_state(vec![
            patch(json!({"id": "forge", "name": "Forge", "version": "1.8.9-11.15.1.2318"})),
            patch(json!({"id": "custom", "name": "Custom", "version": "1"})),
        ]);
        let items = build_items(&state);
        let keys: Vec<&str> = items.iter().map(PatchItem::key).collect();
        assert_eq!(keys, ["forge", "lwjgl2-ime-fix", "custom"]);
        assert!(!items[1].enabled());

        let state = supported_state(vec![patch(json!({
            "id": "lwjgl2-ime-fix",
            "name": "LWJGL2 IME Fix",
            "version": dmcl_install::lwjgl2_ime_fix::PATCH_VERSION
        }))]);
        let items = build_items(&state);
        assert_eq!(items.len(), 1);
        assert!(items[0].enabled());
    }

    #[test]
    fn dragging_moves_items_and_keeps_order() {
        let mut items: Vec<PatchItem> = ["a", "b", "c"]
            .into_iter()
            .map(|id| PatchItem::User {
                patch: Box::new(patch(json!({"id": id, "name": id, "version": "1"}))),
            })
            .collect();
        move_item(
            &mut items,
            drag_list::DragMove {
                from: "a".to_string(),
                target: "c".to_string(),
                after: true,
            },
        );
        let keys: Vec<&str> = items.iter().map(PatchItem::key).collect();
        assert_eq!(keys, ["b", "c", "a"]);
    }

    #[test]
    fn versions_and_subtitles_are_exposed_for_rows() {
        let state = supported_state(vec![
            patch(json!({"id": "forge", "name": "Forge", "version": "1.8.9-11.15.1.2318"})),
            patch(json!({
                "id": "lwjgl2-ime-fix",
                "name": "LWJGL2 IME Fix",
                "version": dmcl_install::lwjgl2_ime_fix::PATCH_VERSION
            })),
            patch(json!({"id": "custom", "name": "Custom", "version": "1.2"})),
        ]);
        let items = build_items(&state);
        assert_eq!(items[0].title(), "Forge");
        assert_eq!(items[0].version(), Some("11.15.1.2318"));
        assert_eq!(
            items[1].version(),
            Some(dmcl_install::lwjgl2_ime_fix::PATCH_VERSION)
        );
        assert_eq!(items[2].title(), "Custom");
        assert_eq!(items[2].version(), Some("1.2"));
        assert_eq!(items[0].subtitle(), "加载器");
        assert_eq!(items[2].subtitle(), "自定义补丁 · custom");
    }

    #[test]
    fn inapplicable_builtins_are_hidden_and_removed() {
        let base: VanillaJson = serde_json::from_value(json!({
            "id": "1.20.1",
            "libraries": []
        }))
        .unwrap();
        let state = PatchState {
            mc_version: "1.20.1".to_string(),
            base,
            patches: vec![patch(json!({
                "id": "lwjgl2-ime-fix",
                "name": "LWJGL2 IME Fix",
                "version": "0.0.1"
            }))],
        };
        assert!(build_items(&state).is_empty());
        assert!(retained_patches(&state).is_empty());
    }

    #[test]
    fn imported_patches_reject_reserved_or_duplicate_ids() {
        let mut items = Vec::new();
        let user = patch(json!({"id": "custom", "name": "Custom", "version": "1"}));
        assert!(add_user_patch(&mut items, user.clone()).is_ok());
        assert!(add_user_patch(&mut items, user).is_err());
        assert!(
            add_user_patch(
                &mut items,
                patch(json!({"id": "forge", "name": "Forge", "version": "1"}))
            )
            .is_err()
        );
        assert!(
            add_user_patch(
                &mut items,
                patch(json!({"id": "lwjgl2-ime-fix", "name": "Fix", "version": "1"}))
            )
            .is_err()
        );
        assert!(
            add_user_patch(
                &mut items,
                patch(json!({"id": "", "name": "No Id", "version": "1"}))
            )
            .is_err()
        );
        assert!(
            add_user_patch(
                &mut items,
                patch(json!({"id": "no-name", "name": " ", "version": "1"}))
            )
            .is_err()
        );
    }

    #[test]
    fn imported_patch_that_breaks_dependency_order_is_rejected() {
        let mut items = vec![PatchItem::User {
            patch: Box::new(patch(json!({
                "id": "dependent",
                "name": "Dependent",
                "version": "1",
                "requires": [{"kind": "patch", "id": "base"}]
            }))),
        }];
        let err = add_user_patch(
            &mut items,
            patch(json!({"id": "base", "name": "Base", "version": "1"})),
        )
        .unwrap_err();
        assert!(err.contains("base"));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].key(), "dependent");
        assert!(dependency_order_valid(&items));
    }

    #[test]
    fn enabling_builtin_that_breaks_dependency_order_is_rejected() {
        let state = supported_state(vec![
            patch(json!({
                "id": "needs-fix",
                "name": "Needs Fix",
                "version": "1",
                "requires": [{"kind": "patch", "id": "lwjgl2-ime-fix"}]
            })),
            patch(json!({
                "id": "lwjgl2-ime-fix",
                "name": "LWJGL2 IME Fix",
                "version": "0.0.1"
            })),
        ]);
        let mut editor = PatchEditor::new(&state);
        let keys: Vec<&str> = editor.items.iter().map(PatchItem::key).collect();
        assert_eq!(keys, ["needs-fix", "lwjgl2-ime-fix"]);

        editor.toggle_builtin("lwjgl2-ime-fix", false).unwrap();
        let err = editor.toggle_builtin("lwjgl2-ime-fix", true).unwrap_err();
        assert!(err.contains("LWJGL2 IME Fix"));
        let enabled: Vec<(&str, bool)> = editor
            .items
            .iter()
            .map(|item| (item.key(), item.enabled()))
            .collect();
        assert_eq!(enabled, [("needs-fix", true), ("lwjgl2-ime-fix", false)]);
    }

    #[test]
    fn patch_dependencies_only_lock_relative_order() {
        let mut items: Vec<PatchItem> = [
            json!({"id": "base", "name": "Base", "version": "1"}),
            json!({"id": "dependent", "name": "Dependent", "version": "1",
                   "requires": [{"kind": "patch", "id": "base"}]}),
            json!({"id": "other", "name": "Other", "version": "1"}),
        ]
        .into_iter()
        .map(|value| PatchItem::User {
            patch: Box::new(patch(value)),
        })
        .collect();
        assert!(dependency_order_valid(&items));
        let keys = |items: &[PatchItem]| -> Vec<String> {
            items.iter().map(|item| item.key().to_string()).collect()
        };

        // 依赖者可以在保持被依赖项在前的范围内移动。
        move_item(
            &mut items,
            drag_list::DragMove {
                from: "dependent".to_string(),
                target: "other".to_string(),
                after: true,
            },
        );
        assert_eq!(keys(&items), ["base", "other", "dependent"]);

        // 把被依赖项拖到依赖者之后会破坏相对顺序，忽略这次移动。
        move_item(
            &mut items,
            drag_list::DragMove {
                from: "base".to_string(),
                target: "dependent".to_string(),
                after: true,
            },
        );
        assert_eq!(keys(&items), ["base", "other", "dependent"]);

        // 无关补丁可以自由移动。
        move_item(
            &mut items,
            drag_list::DragMove {
                from: "other".to_string(),
                target: "base".to_string(),
                after: false,
            },
        );
        assert_eq!(keys(&items), ["other", "base", "dependent"]);
    }

    #[test]
    fn optifine_must_stay_after_forge() {
        let state = supported_state(vec![
            patch(json!({"id": "forge", "name": "Forge", "version": "1.8.9-11.15.1.2318"})),
            patch(json!({"id": "optifine", "name": "OptiFine", "version": "1.8.9_HD_U_H6"})),
        ]);
        let mut items = build_items(&state);
        assert!(dependency_order_valid(&items));
        let before: Vec<String> = items.iter().map(|item| item.key().to_string()).collect();
        assert!(
            before.iter().position(|id| id == "forge")
                < before.iter().position(|id| id == "optifine")
        );

        move_item(
            &mut items,
            drag_list::DragMove {
                from: "optifine".to_string(),
                target: "forge".to_string(),
                after: false,
            },
        );
        let after: Vec<String> = items.iter().map(|item| item.key().to_string()).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn sync_loaders_keeps_changed_loader_in_place_and_removes_deselected() {
        let state = supported_state(vec![
            patch(json!({"id": "forge", "name": "Forge", "version": "1.8.9-11.15.1.2318"})),
            patch(json!({"id": "custom", "name": "Custom", "version": "1"})),
        ]);
        let mut editor = PatchEditor::new(&state);
        let forge = |id: &str, label: &str| vec![(LoaderKind::Forge, version_item(id, label))];

        editor.sync_loaders(&forge("1.8.9-11.15.1.2318", "11.15.1.2318"));
        assert!(!editor.is_dirty());

        editor.sync_loaders(&forge("1.8.9-11.15.1.2319", "11.15.1.2319"));
        let keys: Vec<&str> = editor.items.iter().map(PatchItem::key).collect();
        assert_eq!(keys, ["forge", "lwjgl2-ime-fix", "custom"]);
        assert!(editor.is_dirty());

        editor.sync_loaders(&[]);
        let keys: Vec<&str> = editor.items.iter().map(PatchItem::key).collect();
        assert_eq!(keys, ["lwjgl2-ime-fix", "custom"]);
    }

    #[test]
    fn sync_loaders_inserts_new_loader_before_dependents() {
        let state = supported_state(vec![patch(json!({
            "id": "optifine",
            "name": "OptiFine",
            "version": "1.8.9_HD_U_H6"
        }))]);
        let mut editor = PatchEditor::new(&state);
        editor.sync_loaders(&[
            (
                LoaderKind::Forge,
                version_item("1.8.9-11.15.1.2318", "11.15.1.2318"),
            ),
            (LoaderKind::OptiFine, version_item("HD_U_H6", "HD_U_H6")),
        ]);
        let keys: Vec<&str> = editor.items.iter().map(PatchItem::key).collect();
        assert_eq!(keys, ["forge", "optifine", "lwjgl2-ime-fix"]);
        assert!(dependency_order_valid(&editor.items));

        let requests = editor.requests();
        assert!(matches!(
            requests[0],
            PatchRequest::Loader(ref loader) if loader.kind == LoaderKind::Forge
        ));
        assert!(matches!(
            requests[1],
            PatchRequest::Loader(ref loader) if loader.kind == LoaderKind::OptiFine
        ));
    }

    #[test]
    fn sync_loaders_inserts_new_loader_before_user_dependent() {
        let state = supported_state(vec![patch(json!({
            "id": "needs-forge",
            "name": "Needs Forge",
            "version": "1",
            "requires": [{"kind": "patch", "id": "forge"}]
        }))]);
        let mut editor = PatchEditor::new(&state);
        editor.sync_loaders(&[(
            LoaderKind::Forge,
            version_item("1.8.9-11.15.1.2318", "11.15.1.2318"),
        )]);
        let keys: Vec<&str> = editor.items.iter().map(PatchItem::key).collect();
        assert_eq!(keys, ["lwjgl2-ime-fix", "forge", "needs-forge"]);
        let requests = editor.requests();
        assert!(matches!(
            requests[0],
            PatchRequest::Loader(ref loader) if loader.kind == LoaderKind::Forge
        ));
        assert!(matches!(
            &requests[1],
            PatchRequest::Patch(patch) if patch.id == "needs-forge"
        ));
    }
}
