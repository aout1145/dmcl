//! 「下载 / 自定义」页：新建实例。
//!
//! 页面由两块 `download` 公共组件组装：
//!
//! * [`InstanceSummary`]：图标 + 名称（自动命名 / 用户改过后不再覆盖）+ 分类（v1 禁用）
//!   + 安装按钮；
//! * 一个 [`VersionSelect`] 选 Minecraft 版本；
//! * [`LoaderSelector`] 管其余加载器行，列表随所选 MC 版本动态取；「最新 / 推荐」的
//!   判定与徽标在 `versions` 与加载器选择器里做，组件本身只展示。
//!
//! 加载器互斥与冲突提示由 [`LoaderSelector`] 统一处理：冲突行禁用并提示「与 xx 冲突」，
//! 取消选择后恢复。
//!
//! 用户点安装后主动打开任务列表并立即关闭本页（[`Shell::open_tasks`]）；任务结果由
//! 任务对话框展示。标签的移除由 `AdwTabView` 的 `page-detached` 清理。

mod message;
mod versions;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use dmcl_game::{InstanceLock, VersionRef};
use dmcl_install::{InstallSpec, LoaderKind, default_version_name};
use dmcl_mcmeta::layout::version_dir;

use crate::gui::gtk4::app::page_host::{Page, PageInit, TabTitle};
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::download::common::instance_summary::{
    InstanceSummary, SummaryIn, SummaryInit, SummaryOut,
};
use crate::gui::gtk4::pages::download::common::loader_select::{LoaderMcContext, LoaderSelector};
use crate::gui::gtk4::pages::download::common::version_select::{
    KindChip, SelectIn, SelectOut, VersionItem, VersionSelect, VersionSelectInit,
};
use crate::gui::gtk4::widgets::instance_icon::{IconKind, InstanceIcon, save_png};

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
    loaders: LoaderSelector,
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
    /// 重算自动命名 / 自动图标 / 安装按钮可用性并推给概要组件。
    ///
    /// 用户手动改过名称或图标时，概要组件自己会忽略自动值（它记着「改过没有」）。
    fn refresh_auto(&mut self) {
        let selected = self.loaders.selected();
        // 自动名用展示版本：Forge 的 label 是 version 字段（不带 mcversion），
        // 安装 id 仍是 full_name。
        let loaders: Vec<(LoaderKind, Option<&str>)> = selected
            .iter()
            .map(|(kind, item)| (*kind, Some(item.label.as_str())))
            .collect();

        match &self.mc_version {
            Some(mc) => {
                let name = default_version_name(&mc.id, &loaders);
                let _ = self.summary.sender().send(SummaryIn::SetAutoName(name));
                let loaders: Vec<LoaderKind> = selected.iter().map(|(kind, _)| *kind).collect();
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
        for (kind, item) in self.loaders.selected() {
            // 安装用 id（Forge 是 full_name）；label 只用于展示和自动命名。
            spec = spec.with_loader(kind, item.id);
        }
        if let Some(release_time) = mc.release_time.as_deref() {
            spec = spec.with_default_builtin_patches(release_time);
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
                let lock =
                    InstanceLock::acquire(&VersionRef::new(root.clone(), instance_name.clone()))
                        .await;
                if let Err(err) =
                    crate::config::write_instance_category(&root, &instance_name, &category, &lock)
                        .await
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

        let loaders = LoaderSelector::new(source, move |kind, item| {
            let _ = sender
                .input_sender()
                .send(CustomMsg::LoaderChanged { kind, item });
        });

        let summary_widget = summary.widget().clone();
        let versions_list = gtk::ListBox::new();
        versions_list.add_css_class("boxed-list");
        versions_list.set_selection_mode(gtk::SelectionMode::None);
        versions_list.append(mc.widget());
        for row in loaders.widgets() {
            versions_list.append(&row);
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
        model.tab.set_icon_name("folder-download-symbolic");
        model.loaders.set_minecraft(None);

        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            CustomMsg::McChanged(item) => {
                self.mc_version = item;
                self.loaders
                    .set_minecraft(self.mc_version.as_ref().map(|item| LoaderMcContext {
                        mc_version: item.id.clone(),
                        release_time: item.release_time.clone(),
                    }));
                self.refresh_auto();
            }
            CustomMsg::LoaderChanged { kind, item } => {
                self.loaders.update_selection(kind, item);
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
