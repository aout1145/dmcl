//! 实例设置页的「补丁」分类：按应用顺序列出 Minecraft 快照、加载器 patch、内置补丁与
//! 用户补丁，支持拖动排序、开关内置补丁、导入 / 移除 JSON 补丁，点「应用」统一重建版本
//! JSON。
//!
//! 第一行 Minecraft 固定不可拖动；其余行通过 [`drag_list`] 调整顺序，补丁间依赖只约束
//! 相对先后，违反依赖顺序的拖动会被忽略。列表内容来自 `.dmcl/patches.json` 历史，开关与
//! 顺序的改动先在页面内累积，点「应用」时交给 [`dmcl_install::update_patches_task`] 按顺序
//! 重放并写盘。

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gio;
use relm4::prelude::*;

use dmcl_install::{
    BuiltinPatch, LoaderKind, LoaderRequest, PatchRequest, PatchUpdate, builtin_patch,
    builtin_patches, is_reserved_patch_id, update_patches_task,
};
use dmcl_mcpatch::VersionJsonPatch;

use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::settings::common::drag_list;

use super::loaders::{PatchState, PatchSupport, read_patch_support, ui_version};

pub(crate) struct PatchesInit {
    pub shell: Rc<Shell>,
    pub page_toast: PageToast,
    pub root_path: PathBuf,
    pub name: String,
}

/// 补丁页内部的列表项。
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
            } => Some(PatchRequest::Loader(LoaderRequest {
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

/// 名称后接小号、变淡的版本号；拼成 Pango 标记前先转义纯文本。
fn title_markup(title: &str, version: Option<&str>) -> String {
    let title = gtk::glib::markup_escape_text(title);
    match version {
        Some(version) => format!(
            "{title} <span size=\"small\" alpha=\"60%\">{}</span>",
            gtk::glib::markup_escape_text(version)
        ),
        None => title.into(),
    }
}

fn matches_saved(item: &PatchItem, saved: &VersionJsonPatch) -> bool {
    match item {
        PatchItem::Loader { kind, .. } => LoaderKind::from_patch_id(&saved.id) == Some(*kind),
        PatchItem::Builtin { patch, .. } => saved.id.eq_ignore_ascii_case(patch.id),
        PatchItem::User { patch } => {
            saved.id == patch.id
                && serde_json::to_value(patch.as_ref()).ok() == serde_json::to_value(saved).ok()
        }
    }
}

fn is_dirty(items: &[PatchItem], saved_patches: &[VersionJsonPatch]) -> bool {
    let enabled: Vec<&PatchItem> = items.iter().filter(|item| item.enabled()).collect();
    enabled.len() != saved_patches.len()
        || enabled
            .iter()
            .zip(saved_patches)
            .any(|(item, saved)| !matches_saved(item, saved))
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
    items.push(PatchItem::User {
        patch: Box::new(patch),
    });
    Ok(())
}

fn choose_patch_file(sender: &ComponentSender<PatchesPage>) {
    let Some(parent) = relm4::main_adw_application().active_window() else {
        return;
    };
    let dialog = gtk::FileDialog::builder()
        .title("选择补丁文件")
        .accept_label("导入")
        .build();
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("JSON 补丁"));
    filter.add_pattern("*.json");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    dialog.set_default_filter(Some(&filter));
    let sender = sender.clone();
    dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            let _ = sender.input_sender().send(PatchesMsg::ImportPicked(path));
        }
    });
}

/// 补丁页发给实例设置页的输出。
#[derive(Debug)]
pub(crate) enum PatchesOut {
    Dirty(bool),
    Busy(bool),
}

/// 补丁页收到的消息。
#[derive(Debug)]
pub(crate) enum PatchesMsg {
    Reload,
    Renamed(String),
    SetLocked(bool),
    DiscardChanges,
    Move(drag_list::DragMove),
    Toggle { key: String, enabled: bool },
    Remove(String),
    Add,
    ImportPicked(PathBuf),
    Imported(Result<Box<VersionJsonPatch>, String>),
    Apply,
    ApplyFinished(Result<(), String>),
}

pub(crate) struct PatchesPage {
    shell: Rc<Shell>,
    config: ConfigRef,
    page_toast: PageToast,
    root_path: PathBuf,
    name: String,
    supported: bool,
    reason: Option<String>,
    group: adw::PreferencesGroup,
    /// 固定的第一行：Minecraft 快照，不参与拖动。
    mc_row: adw::ActionRow,
    items: Vec<PatchItem>,
    saved_patches: Vec<VersionJsonPatch>,
    rows: FactoryVecDeque<PatchRow>,
    busy: bool,
    /// 另一页正在执行写实例的操作，本页控件与动作都要禁用。
    locked: bool,
    reported_busy: bool,
    reported_dirty: bool,
}

impl PatchesPage {
    fn is_dirty(&self) -> bool {
        is_dirty(&self.items, &self.saved_patches)
    }

    fn is_locked_out(&self) -> bool {
        self.busy || self.locked
    }

    fn can_apply(&self) -> bool {
        self.supported && !self.is_locked_out() && self.is_dirty()
    }

    fn apply_hint(&self) -> &'static str {
        if self.busy {
            "正在应用补丁…"
        } else if self.locked {
            "正在处理其它实例操作…"
        } else if self.is_dirty() {
            "有尚未应用的补丁更改。"
        } else {
            "补丁与当前实例一致。"
        }
    }

    fn sync_outputs(&mut self, sender: &ComponentSender<Self>) {
        if self.busy != self.reported_busy {
            self.reported_busy = self.busy;
            let _ = sender.output(PatchesOut::Busy(self.busy));
        }
        let dirty = self.is_dirty();
        if dirty != self.reported_dirty {
            self.reported_dirty = dirty;
            let _ = sender.output(PatchesOut::Dirty(dirty));
        }
        self.group.set_sensitive(!self.is_locked_out());
    }

    fn reload(&mut self) {
        let support = read_patch_support(&self.root_path, &self.name);
        self.apply_support(support);
    }

    fn apply_support(&mut self, support: PatchSupport) {
        match support {
            PatchSupport::Supported(state) => {
                let state = *state;
                self.supported = true;
                self.reason = None;
                self.saved_patches = retained_patches(&state);
                self.items = build_items(&state);
                self.mc_row
                    .set_title(&title_markup("Minecraft", Some(&state.mc_version)));
                self.mc_row.set_subtitle("");
                self.mc_row.set_visible(true);
            }
            PatchSupport::Unsupported(reason) => {
                self.supported = false;
                self.reason = Some(reason);
                self.saved_patches.clear();
                self.items.clear();
                self.mc_row.set_title("Minecraft");
                self.mc_row.set_subtitle("");
                self.mc_row.set_visible(false);
            }
        }
        self.group.set_visible(self.supported);
        self.refresh_rows();
    }

    fn refresh_rows(&mut self) {
        let inits: Vec<PatchRowInit> = self
            .items
            .iter()
            .map(|item| PatchRowInit {
                key: item.key().to_string(),
                title: title_markup(item.title(), item.version()),
                subtitle: gtk::glib::markup_escape_text(&item.subtitle()).into(),
                action: item.action(),
            })
            .collect();
        let mut guard = self.rows.guard();
        guard.clear();
        for init in inits {
            guard.push_back(init);
        }
    }

    fn apply(&mut self, sender: &ComponentSender<Self>) {
        if !self.can_apply() {
            return;
        }
        let patches: Vec<PatchRequest> = self.items.iter().filter_map(PatchItem::request).collect();
        let options = {
            let config = self.config.read();
            config.install_options(config.download_source(), &self.root_path)
        };
        let options = match options {
            Ok(options) => Arc::new(options),
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法应用补丁：{err:#}"));
                return;
            }
        };
        let update = PatchUpdate {
            version_name: self.name.clone(),
            patches,
        };
        self.busy = true;
        let shell = Rc::clone(&self.shell);
        let name = self.name.clone();
        let sender = sender.clone();
        relm4::spawn_local(async move {
            match update_patches_task(options, update).await {
                Ok(graph) => {
                    let handle = shell.run(format!("调整 {name} 的补丁"), graph);
                    shell.open_tasks();
                    let result = match handle.finished().await {
                        Ok(_) => Ok(()),
                        Err(err) => Err(format!("应用补丁失败：{err}")),
                    };
                    let _ = sender
                        .input_sender()
                        .send(PatchesMsg::ApplyFinished(result));
                }
                Err(err) => {
                    let _ = sender
                        .input_sender()
                        .send(PatchesMsg::ApplyFinished(Err(format!(
                            "无法应用补丁：{err:#}"
                        ))));
                }
            }
        });
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for PatchesPage {
    type Init = PatchesInit;
    type Input = PatchesMsg;
    type Output = PatchesOut;

    view! {
        adw::PreferencesPage {
            #[local_ref]
            patch_group -> adw::PreferencesGroup {},

            adw::PreferencesGroup {
                set_title: "补丁",
                set_description: Some("补丁按从上到下的顺序应用。"),
                #[watch]
                set_visible: !model.supported,

                adw::ActionRow {
                    set_title: "无法调整补丁",
                    set_activatable: false,
                    set_use_markup: false,
                    #[watch]
                    set_subtitle: model.reason.as_deref().unwrap_or(""),
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.supported,
                #[watch]
                set_sensitive: !model.is_locked_out(),

                adw::ActionRow {
                    set_title: "添加补丁",
                    set_subtitle: "从 JSON 文件导入补丁",
                    set_use_markup: false,
                    set_activatable: false,
                    add_suffix = &gtk::Button {
                        set_label: "添加",
                        set_valign: gtk::Align::Center,
                        connect_clicked => PatchesMsg::Add,
                    },
                },
            },

            adw::PreferencesGroup {
                #[watch]
                set_visible: model.supported,

                adw::ActionRow {
                    set_title: "应用补丁更改",
                    set_use_markup: false,
                    #[watch]
                    set_subtitle: &model.apply_hint(),
                    add_suffix = &gtk::Button {
                        set_label: "应用",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_sensitive: model.can_apply(),
                        connect_clicked => PatchesMsg::Apply,
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let PatchesInit {
            shell,
            page_toast,
            root_path,
            name,
        } = init;
        let config = config_store::store().config();

        let patch_group = adw::PreferencesGroup::builder()
            .title("补丁")
            .description("补丁按从上到下的顺序应用。")
            .build();
        let mc_row = adw::ActionRow::builder()
            .title("Minecraft")
            .use_markup(true)
            .activatable(false)
            .build();
        patch_group.add(&mc_row);
        let rows = FactoryVecDeque::builder()
            .launch(patch_group.clone())
            .forward(sender.input_sender(), |out| match out {
                PatchRowOut::Move(mv) => PatchesMsg::Move(mv),
                PatchRowOut::Toggle { key, enabled } => PatchesMsg::Toggle { key, enabled },
                PatchRowOut::Remove(key) => PatchesMsg::Remove(key),
            });

        let mut model = Self {
            shell,
            config,
            page_toast,
            root_path,
            name,
            supported: false,
            reason: None,
            group: patch_group.clone(),
            mc_row,
            items: Vec::new(),
            saved_patches: Vec::new(),
            rows,
            busy: false,
            locked: false,
            reported_busy: false,
            reported_dirty: false,
        };
        model.reload();
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        let report = sender.clone();
        self.handle(message, sender);
        self.sync_outputs(&report);
    }
}

impl PatchesPage {
    fn handle(&mut self, message: PatchesMsg, sender: ComponentSender<Self>) {
        match message {
            PatchesMsg::Reload => {
                if !self.is_locked_out() {
                    self.reload();
                }
            }
            PatchesMsg::Renamed(name) => {
                self.name = name;
                if !self.is_locked_out() {
                    self.reload();
                }
            }
            PatchesMsg::SetLocked(locked) => {
                self.locked = locked;
            }
            PatchesMsg::DiscardChanges => {
                self.reload();
            }
            PatchesMsg::Move(mv) => {
                if self.is_locked_out() {
                    return;
                }
                move_item(&mut self.items, mv);
                self.refresh_rows();
            }
            PatchesMsg::Toggle { key, enabled } => {
                if self.is_locked_out() {
                    return;
                }
                if let Some(PatchItem::Builtin {
                    enabled: current, ..
                }) = self
                    .items
                    .iter_mut()
                    .find(|item| item.key() == key && matches!(item, PatchItem::Builtin { .. }))
                {
                    *current = enabled;
                }
                self.refresh_rows();
            }
            PatchesMsg::Remove(key) => {
                if self.is_locked_out() {
                    return;
                }
                if let Some(index) = self
                    .items
                    .iter()
                    .position(|item| matches!(item, PatchItem::User { .. }) && item.key() == key)
                {
                    self.items.remove(index);
                    self.refresh_rows();
                }
            }
            PatchesMsg::Add => {
                if !self.is_locked_out() && self.supported {
                    choose_patch_file(&sender);
                }
            }
            PatchesMsg::ImportPicked(path) => {
                if self.is_locked_out() {
                    return;
                }
                let sender = sender.clone();
                relm4::spawn(async move {
                    let result = match tokio::fs::read_to_string(&path).await {
                        Ok(text) => serde_json::from_str::<VersionJsonPatch>(&text)
                            .map(Box::new)
                            .map_err(|err| format!("无法解析补丁 JSON：{err}")),
                        Err(err) => Err(format!("无法读取补丁文件 {}：{err}", path.display())),
                    };
                    let _ = sender.input_sender().send(PatchesMsg::Imported(result));
                });
            }
            PatchesMsg::Imported(result) => {
                if self.is_locked_out() {
                    return;
                }
                match result.and_then(|patch| add_user_patch(&mut self.items, *patch)) {
                    Ok(()) => self.refresh_rows(),
                    Err(err) => self.shell.page_toast(&self.page_toast, &err),
                }
            }
            PatchesMsg::Apply => self.apply(&sender),
            PatchesMsg::ApplyFinished(Ok(())) => {
                self.busy = false;
                self.reload();
                self.shell.page_toast(&self.page_toast, "已应用补丁");
            }
            PatchesMsg::ApplyFinished(Err(err)) => {
                self.busy = false;
                self.shell.page_toast(&self.page_toast, &err);
            }
        }
    }
}

/// 补丁列表里的一行（不含固定的 Minecraft 行）。
struct PatchRow {
    key: String,
    title: String,
    subtitle: String,
    action: RowAction,
}

struct PatchRowInit {
    key: String,
    title: String,
    subtitle: String,
    action: RowAction,
}

#[derive(Debug)]
enum PatchRowOut {
    Move(drag_list::DragMove),
    Toggle { key: String, enabled: bool },
    Remove(String),
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for PatchRow {
    type Init = PatchRowInit;
    type Input = ();
    type Output = PatchRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: true,
            set_title: &self.title,
            set_subtitle: &self.subtitle,
            set_activatable: false,

            #[name(drag_handle)]
            add_prefix = &gtk::Image {},

            #[name(toggle)]
            add_suffix = &gtk::Switch {
                set_valign: gtk::Align::Center,
                set_visible: self.action.has_switch(),
                set_active: self.action.enabled(),
            },

            #[name(remove_button)]
            add_suffix = &gtk::Button {
                set_icon_name: "user-trash-symbolic",
                set_tooltip_text: Some("移除补丁"),
                add_css_class: "flat",
                add_css_class: "error",
                set_valign: gtk::Align::Center,
                set_visible: self.action == RowAction::User,
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        Self {
            key: init.key,
            title: init.title,
            subtitle: init.subtitle,
            action: init.action,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();

        match self.action {
            RowAction::Builtin { .. } => {
                let key = self.key.clone();
                let sender = sender.clone();
                widgets.toggle.connect_active_notify(move |switch| {
                    let _ = sender.output(PatchRowOut::Toggle {
                        key: key.clone(),
                        enabled: switch.is_active(),
                    });
                });
            }
            RowAction::User => {
                let key = self.key.clone();
                let sender = sender.clone();
                widgets.remove_button.connect_clicked(move |_| {
                    let _ = sender.output(PatchRowOut::Remove(key.clone()));
                });
            }
            RowAction::Loader => {}
        }

        drag_list::attach(
            root.upcast_ref(),
            &widgets.drag_handle,
            self.key.clone(),
            move |mv| {
                let _ = sender.output(PatchRowOut::Move(mv));
            },
        );

        widgets
    }

    fn update(&mut self, _message: (), _sender: FactorySender<Self>) {}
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
        assert!(!is_dirty(&items, &saved));
        let saved_with_builtin = vec![
            patch(json!({
                "id": "lwjgl2-ime-fix",
                "name": "LWJGL2 IME Fix",
                "version": dmcl_install::lwjgl2_ime_fix::PATCH_VERSION
            })),
            saved[0].clone(),
        ];
        assert!(is_dirty(&items, &saved_with_builtin));

        // 同一个 id 的用户补丁内容变了也要算作未应用。
        let mut replacement = state.patches;
        replacement[0].name = "Changed".to_string();
        assert!(is_dirty(&items, &replacement));

        // 内置补丁版本落后不算页面上的未应用改动。
        let saved_builtin = vec![patch(json!({
            "id": "lwjgl2-ime-fix",
            "name": "LWJGL2 IME Fix",
            "version": "0.0.1"
        }))];
        let state = supported_state(saved_builtin.clone());
        let items = build_items(&state);
        assert!(items[0].enabled());
        assert!(!is_dirty(&items, &saved_builtin));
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
    fn versions_are_rendered_next_to_the_title() {
        assert_eq!(
            title_markup("A&B", Some("1<2")),
            "A&amp;B <span size=\"small\" alpha=\"60%\">1&lt;2</span>"
        );
        assert_eq!(title_markup("Only", None), "Only");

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
        assert_eq!(items[0].version(), Some("11.15.1.2318"));
        assert_eq!(
            items[1].version(),
            Some(dmcl_install::lwjgl2_ime_fix::PATCH_VERSION)
        );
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
}
