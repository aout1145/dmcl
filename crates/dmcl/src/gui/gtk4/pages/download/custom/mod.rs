//! 「下载 / 自定义」页：新建实例。
//!
//! 页面由两块 `download` 公共组件组装：
//!
//! * [`InstanceSummary`]：图标 + 名称（自动命名 / 用户改过后不再覆盖）+ 分类（v1 禁用）
//!   + 安装按钮；
//! * 五个 [`VersionSelect`]：Minecraft、Forge、Fabric、NeoForge、OptiFine，加载器列表随
//!   所选 MC 版本动态取；「最新 / 推荐」的判定与徽标在 `versions` 子模块里做，组件本身只展示。
//! * 一个 [`adw::SwitchRow`]：中文输入补丁。它没有版本可选，开启即按目标版本的 LWJGL 生成补丁。
//!
//! 加载器互斥规则来自 `dmcl_install::LoaderKind::conflicts_with`：Forge / Fabric /
//! NeoForge 互斥，Fabric / NeoForge 与 OptiFine 互斥。因此 Forge 可以和 OptiFine 叠加，
//! 而 Fabric / NeoForge 与两者都冲突；选中后冲突行会被禁用并提示「与 xx 冲突」，
//! 取消选择后恢复。
//!
//! 用户点安装后主动打开任务列表并立即关闭本页（[`Shell::open_tasks`]）；任务结果由
//! 任务对话框展示。标签的移除由 `AdwTabView` 的 `page-detached` 清理。

pub(crate) mod loaders;
mod message;
mod versions;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use dmcl_install::{default_version_name, InstallSpec, LoaderAvailability, LoaderKind};
use dmcl_mcmeta::layout::version_dir;

use crate::gui::gtk4::app::page_host::{Page, PageInit, TabTitle};
use crate::gui::gtk4::app::{config_store, ConfigRef, PageToast, Shell};
use crate::gui::gtk4::pages::download::common::instance_summary::{
    InstanceSummary, SummaryIn, SummaryInit, SummaryOut,
};
use crate::gui::gtk4::pages::download::common::version_select::{
    KindChip, SelectAvailability, SelectIn, SelectOut, VersionItem, VersionSelect,
    VersionSelectInit,
};
use crate::gui::gtk4::widgets::instance_icon::{save_png, IconKind, InstanceIcon};

use loaders::{inputfix_selection, loader_init, LoaderSlot, LOADER_KINDS};
use message::CustomMsg;
use versions::mc_fetcher;

pub(crate) struct CustomPage {
    /// 标签标题句柄：改标题、安装发起后关页都走它。
    tab: TabTitle,
    shell: Rc<Shell>,
    page_toast: PageToast,
    /// 共享配置的只读句柄；安装时现读，始终是最新值。
    config: ConfigRef,
    root_path: PathBuf,
    summary: Controller<InstanceSummary>,
    /// MC 版本下拉（只保活，页面不再向它发消息）。
    _mc: Controller<VersionSelect>,
    loaders: Vec<LoaderSlot>,
    mc_version: Option<VersionItem>,
    /// 概要组件当前显示的名称（自动 / 用户编辑都由 `NameChanged` 同步）。
    name: String,
}

/// 标签标题：`安装 <实例名>`；还没名字时用「安装 新实例」。
fn install_tab_title(name: &str) -> String {
    if name.trim().is_empty() {
        "安装 新实例".to_string()
    } else {
        format!("安装 {name}")
    }
}

impl CustomPage {
    /// 按冲突组刷新加载器冲突：共享任意一个组的已选行会让本行禁用并显示「与 xx 冲突」。
    fn refresh_loader_conflicts(&self) {
        for (index, slot) in self.loaders.iter().enumerate() {
            let conflict = self
                .loaders
                .iter()
                .enumerate()
                .find_map(|(other_index, other)| {
                    (other_index != index
                        && other.selection().is_some()
                        && slot.kind.conflicts_with(other.kind))
                    .then(|| other.kind.display_name().to_string())
                });
            slot.set_conflict(conflict);
        }
    }

    /// 按当前 MC 版本的发布时间重算每行加载器的显示状态。
    ///
    /// 没选 MC 版本、或版本清单里没有发布时间时全部隐藏；加载器本身不支持的隐藏，
    /// 支持但不能自动安装的保留行并置灰，能自动安装的行才给取数上下文。
    fn refresh_loader_availability(&mut self) {
        let mc = self
            .mc_version
            .as_ref()
            .map(|item| (item.id.clone(), item.detail.clone()));
        for slot in &mut self.loaders {
            let (availability, context) = match &mc {
                Some((id, Some(date))) => match slot.kind.availability(date) {
                    LoaderAvailability::Auto => (SelectAvailability::Shown, Some(id.clone())),
                    LoaderAvailability::ManualOnly => (
                        SelectAvailability::Unavailable("该版本不支持自动安装".to_string()),
                        None,
                    ),
                    LoaderAvailability::Unsupported => (SelectAvailability::Hidden, None),
                },
                _ => (SelectAvailability::Hidden, None),
            };
            if !matches!(availability, SelectAvailability::Shown) {
                slot.clear_selection();
            }
            slot.set_availability(availability);
            slot.set_context(context);
        }
    }

    /// 重算自动命名 / 自动图标 / 安装按钮可用性并推给概要组件。
    ///
    /// 用户手动改过名称或图标时，概要组件自己会忽略自动值（它记着「改过没有」）。
    fn refresh_auto(&mut self) {
        let selected: Vec<(LoaderKind, String)> = self
            .loaders
            .iter()
            .filter_map(|slot| {
                slot.selection()
                    // 自动名用展示版本：Forge 的 label 是 version 字段（不带 mcversion），
                    // 安装 id 仍是 full_name。
                    .map(|item| (slot.kind, item.label))
            })
            .collect();
        let loaders: Vec<(LoaderKind, Option<&str>)> = selected
            .iter()
            .map(|(kind, label)| (*kind, Some(label.as_str())))
            .collect();

        match &self.mc_version {
            Some(mc) => {
                let name = default_version_name(&mc.id, &loaders);
                let _ = self.summary.sender().send(SummaryIn::SetAutoName(name));
                let loaders: Vec<LoaderKind> = self
                    .loaders
                    .iter()
                    .filter(|slot| slot.selection().is_some())
                    .map(|slot| slot.kind)
                    .collect();
                let icon = IconKind::auto(Some(&mc.kind), &loaders);
                let _ = self
                    .summary
                    .sender()
                    .send(SummaryIn::SetAutoIcon(InstanceIcon::Asset(icon)));
            }
            None => {
                // 没选 MC 版本：清掉自动命名，安装不可用。
                let _ = self
                    .summary
                    .sender()
                    .send(SummaryIn::SetAutoName(String::new()));
                let _ = self
                    .summary
                    .sender()
                    .send(SummaryIn::SetAutoIcon(InstanceIcon::Asset(
                        IconKind::Release,
                    )));
            }
        }
        let _ = self
            .summary
            .sender()
            .send(SummaryIn::SetReady(self.mc_version.is_some()));
    }

    /// 安装当前装配：把任务交给任务对话框，然后打开任务列表并立即关页。
    fn install(&mut self, name: String, category: String, icon: Option<PathBuf>) {
        let Some(mc) = self.mc_version.clone() else {
            self.shell
                .page_toast(&self.page_toast, "请先选择 Minecraft 版本");
            return;
        };
        let mut spec = InstallSpec::new(mc.id, name.clone());
        for slot in &self.loaders {
            if let Some(item) = slot.selection() {
                // 安装用 id（Forge 是 full_name）；label 只用于展示和自动命名。
                spec = spec.with_loader(slot.kind, item.id);
            }
        }
        let options = {
            let config = self.config.read();
            config.install_options(config.download_source(), &self.root_path)
        };
        let options = match options {
            Ok(options) => Arc::new(options),
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法安装：{err:#}"));
                return;
            }
        };
        // 结果句柄用来在安装成功后写入分类；任务本身已经在 Shell / 任务对话框那边独立跑。
        let handle = self.shell.run(
            format!("安装 {name}"),
            dmcl_install::install_task(options, spec),
        );
        let category = category.trim().to_string();
        let shell = Rc::clone(&self.shell);
        let root = self.root_path.clone();
        let instance_name = name;
        relm4::spawn_local(async move {
            // 安装是版本级原子的：失败 / 取消会回滚整个版本目录，分类和图标也不留下。
            if handle.finished().await.is_err() {
                return;
            }
            if !category.is_empty() {
                if let Err(err) =
                    crate::config::write_instance_category(&root, &instance_name, &category).await
                {
                    shell.global_toast(&format!("写入实例分类失败：{err:#}"));
                }
            }
            if let Some(source) = icon {
                let destination = version_dir(&root, &instance_name).join("logo.png");
                if let Err(err) = save_png(&source, &destination) {
                    shell.global_toast(&format!("写入实例图标失败：{err}"));
                }
            }
        });
        // 先打开任务对话框，再在下一轮 idle 关页：关页只会移除标签，不影响对话框。
        // 关页会丢掉页面本体，所以先用克隆拿住 `TabTitle`，idle 里不再碰 `self`。
        self.shell.open_tasks();
        let tab = self.tab.clone();
        gtk::glib::idle_add_local_once(move || tab.close());
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for CustomPage {
    type Init = PageInit<(Rc<Shell>, PathBuf, Vec<String>)>;
    type Input = CustomMsg;
    type Output = ();

    view! {
        gtk::ScrolledWindow {
            set_hscrollbar_policy: gtk::PolicyType::Never,
            set_vexpand: true,

            gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_spacing: 18,
                set_margin_all: 18,

                #[local_ref]
                summary_widget -> gtk::Box {},

                #[local_ref]
                versions_list -> gtk::ListBox {},
            }
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let PageInit {
            tab,
            args: (shell, root_path, categories),
        } = init;
        let page_toast = PageToast::new(&root_widget);
        let config = config_store::store().config();
        let source = config.read().download_source();

        let summary = InstanceSummary::builder()
            .launch(SummaryInit {
                categories,
                root_path: root_path.clone(),
            })
            .forward(sender.input_sender(), |out| match out {
                SummaryOut::Install {
                    name,
                    category,
                    icon,
                } => CustomMsg::Install {
                    name,
                    category,
                    icon,
                },
                SummaryOut::NameChanged(name) => CustomMsg::NameChanged(name),
            });

        let mc = VersionSelect::builder()
            .launch(VersionSelectInit {
                title: "Minecraft 版本".to_string(),
                fetch: mc_fetcher(source.clone()),
                chips: vec![
                    KindChip::new("release", "正式版", true),
                    KindChip::new("snapshot", "快照版", false),
                    KindChip::new("old", "远古版", false),
                ],
                show_search: true,
                allow_none: false,
                initially_expanded: true,
                initially_visible: true,
            })
            .forward(sender.input_sender(), |out| {
                CustomMsg::McChanged(take_selection(out))
            });

        // 加载器行：按表逐个建，输出带上槽位下标。中文输入补丁没有版本可选，用开关。
        let mut loaders = Vec::new();
        for (slot, &kind) in LOADER_KINDS.iter().enumerate() {
            let loader = if kind == LoaderKind::Lwjgl2ImeFix {
                LoaderSlot::switch(kind, {
                    let sender = sender.clone();
                    move |active| {
                        let _ = sender.input_sender().send(CustomMsg::LoaderChanged {
                            slot,
                            item: inputfix_selection(active),
                        });
                    }
                })
            } else {
                let select = VersionSelect::builder()
                    .launch(loader_init(kind, source.clone(), false))
                    .forward(sender.input_sender(), move |out| CustomMsg::LoaderChanged {
                        slot,
                        item: take_selection(out),
                    });
                LoaderSlot::select(kind, select)
            };
            loaders.push(loader);
        }

        let summary_widget = summary.widget().clone();
        let versions_list = gtk::ListBox::new();
        versions_list.add_css_class("boxed-list");
        versions_list.set_selection_mode(gtk::SelectionMode::None);
        versions_list.append(mc.widget());
        for slot in &loaders {
            versions_list.append(&slot.widget());
        }

        // 打开页面时：MC 版本清单先取起来（不依赖上下文）。
        let _ = mc.sender().send(SelectIn::SetContext(Some(String::new())));

        let mut model = CustomPage {
            tab,
            shell,
            page_toast,
            config,
            root_path,
            summary,
            _mc: mc,
            loaders,
            mc_version: None,
            name: String::new(),
        };
        model.tab.set_title(&install_tab_title(""));
        model.refresh_loader_availability();

        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            CustomMsg::McChanged(item) => {
                let old_context = self.mc_version.as_ref().map(|item| item.id.clone());
                self.mc_version = item;
                let context = self.mc_version.as_ref().map(|item| item.id.clone());
                // 只有 MC 上下文真的变了才让加载器选择失效；重复选同一个版本时保留。
                if old_context != context {
                    for slot in &mut self.loaders {
                        slot.clear_selection();
                    }
                    self.refresh_loader_availability();
                    self.refresh_loader_conflicts();
                }
                self.refresh_auto();
            }
            CustomMsg::LoaderChanged { slot, item } => {
                self.loaders[slot].update_selection(item);
                // 同组其它行由组件自己禁用；这里只同步「与 xx 冲突」提示。
                self.refresh_loader_conflicts();
                self.refresh_auto();
            }
            CustomMsg::NameChanged(name) => {
                self.name = name;
                self.tab.set_title(&install_tab_title(&self.name));
                // 名称被清空 = 放弃手动命名：重新计算并推自动名，让概要组件重新接管。
                if self.name.trim().is_empty() {
                    self.refresh_auto();
                }
            }
            CustomMsg::Install {
                name,
                category,
                icon,
            } => self.install(name, category, icon),
        }
    }
}

impl Page for CustomPage {
    type Args = (Rc<Shell>, PathBuf, Vec<String>);
}

/// 从组件输出里取选择（`Changed` 是唯一输出）。
fn take_selection(out: SelectOut) -> Option<VersionItem> {
    match out {
        SelectOut::Changed(item) => item,
    }
}

#[cfg(test)]
mod tests {
    use super::install_tab_title;

    #[test]
    fn tab_title_has_install_prefix() {
        assert_eq!(install_tab_title(""), "安装 新实例");
        assert_eq!(install_tab_title("  "), "安装 新实例");
        assert_eq!(install_tab_title("26.3"), "安装 26.3");
        assert_eq!(
            install_tab_title("26.3-forge-47.2.0"),
            "安装 26.3-forge-47.2.0"
        );
    }
}
