//! 「下载 / 整合包」页：从本地 Modrinth `.mrpack` 或 CurseForge 整合包 zip 创建实例。
//!
//! 主页的文件向导选好整合包后打开本页，初始化即异步解析选中的文件（CurseForge 需要在线
//! 查询文件信息），解析成功把整合包信息、自动命名与自动图标推给 `InstanceSummary`；失败
//! 展示错误原因且不创建任何目录。点安装后通过 `dmcl-modpack` 构造安装任务图，与普通安装
//! 一样走单任务对话框与安装后收尾组件。

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gio;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{Providers, effective_api_key};
use dmcl_install::LoaderKind;
use dmcl_modpack::{Modpack, resolve_local};

use crate::app::page_host::{Page, PageInit, TabTitle};
use crate::app::{ConfigRef, PageToast, Shell, config_store};
use crate::pages::download::common::instance_summary::{
    InstanceSummary, SummaryIn, SummaryInit, SummaryOut,
};
use crate::pages::download::custom::post_install::{self, PostInstallInit};
use crate::widgets::instance_icon::{IconKind, InstanceIcon};

/// 文件选择与解析的互斥状态。
enum PackState {
    Resolving { path: PathBuf },
    Ready { pack: Arc<Modpack> },
    Failed { message: String },
}

#[derive(Debug)]
pub(crate) enum ModpackMsg {
    FilePicked(PathBuf),
    NameChanged(String),
    Install {
        name: String,
        category: String,
        icon: Option<PathBuf>,
    },
}

#[derive(Debug)]
pub(crate) enum ModpackCmd {
    Resolved {
        generation: u64,
        result: Result<Modpack, String>,
    },
}

pub(crate) struct ModpackPage {
    tab: TabTitle,
    shell: Rc<Shell>,
    page_toast: PageToast,
    config: ConfigRef,
    root_path: PathBuf,
    summary: Controller<InstanceSummary>,
    state: PackState,
    generation: u64,
    name: String,
}

fn install_tab_title(name: &str) -> String {
    if name.trim().is_empty() {
        "安装 新实例".to_string()
    } else {
        format!("安装 {name}")
    }
}

pub(crate) fn choose_modpack_file(on_pick: impl FnOnce(PathBuf) + 'static) {
    let Some(parent) = relm4::main_adw_application().active_window() else {
        return;
    };
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("整合包文件 (*.mrpack, *.zip)"));
    filter.add_pattern("*.mrpack");
    filter.add_pattern("*.zip");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title("选择整合包文件")
        .accept_label("选择")
        .filters(&filters)
        .build();
    dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            on_pick(path);
        }
    });
}

impl ModpackPage {
    fn stack_page(&self) -> &'static str {
        match self.state {
            PackState::Resolving { .. } => "loading",
            PackState::Failed { .. } => "failed",
            PackState::Ready { .. } => "content",
        }
    }

    fn resolving_label(&self) -> String {
        match &self.state {
            PackState::Resolving { path } => format!(
                "正在解析 {}…",
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
            ),
            _ => String::new(),
        }
    }

    /// `AdwStatusPage` 的描述按 Pango 标记解析，错误文本必须先转义。
    fn error_markup(&self) -> Option<String> {
        match &self.state {
            PackState::Failed { message } => Some(glib::markup_escape_text(message).to_string()),
            _ => None,
        }
    }

    fn pack_subtitle(&self) -> String {
        let PackState::Ready { pack, .. } = &self.state else {
            return String::new();
        };
        let mut parts = vec![pack.format.display_name().to_string()];
        if let Some(version) = pack.version.as_deref() {
            parts.push(format!("版本 {version}"));
        }
        if let Some(author) = pack.author.as_deref() {
            parts.push(format!("作者 {author}"));
        }
        parts.join(" · ")
    }

    fn minecraft_subtitle(&self) -> String {
        let PackState::Ready { pack, .. } = &self.state else {
            return String::new();
        };
        let mut text = pack.minecraft_version.clone();
        if !pack.loaders.is_empty() {
            let loaders: Vec<String> = pack
                .loaders
                .iter()
                .map(|loader| format!("{} {}", loader.kind.display_name(), loader.version))
                .collect();
            text.push_str(" · ");
            text.push_str(&loaders.join(" · "));
        }
        text
    }

    fn files_subtitle(&self) -> String {
        let PackState::Ready { pack, .. } = &self.state else {
            return String::new();
        };
        let mut text = format!("{} 个文件", pack.files.len());
        if pack.skipped_files > 0 {
            text.push_str(&format!(
                "，跳过 {} 个客户端不支持的文件",
                pack.skipped_files
            ));
        }
        text
    }

    fn start_resolve(&mut self, path: PathBuf, sender: &ComponentSender<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.state = PackState::Resolving { path: path.clone() };
        let _ = self.summary.sender().send(SummaryIn::SetReady(false));

        let (source, api_key) = {
            let config = self.config.read();
            let source = config.download_source();
            let api_key =
                effective_api_key(config.download.curseforge_api_key()).map(str::to_string);
            (source, api_key)
        };
        let providers = Arc::new(Providers::new(source, api_key.as_deref()));
        sender.oneshot_command(async move {
            let result = resolve_local(&path, &providers)
                .await
                .map_err(|err| format!("{err:#}"));
            ModpackCmd::Resolved { generation, result }
        });
    }

    fn install(&mut self, name: String, category: String, icon: Option<PathBuf>) {
        let PackState::Ready { pack } = &self.state else {
            self.shell
                .page_toast(&self.page_toast, "请先选择并解析整合包文件");
            return;
        };
        let pack = Arc::clone(pack);
        let spec = pack.install_spec(name.clone());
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
        let handle = self.shell.run_in_dialog(
            format!("安装 {name}"),
            dmcl_modpack::install_modpack_task(options, spec, pack),
        );
        post_install::spawn(PostInstallInit {
            handle,
            shell: Rc::clone(&self.shell),
            root_path: self.root_path.clone(),
            name,
            category: category.trim().to_string(),
            icon,
        });
        let tab = self.tab.clone();
        glib::idle_add_local_once(move || tab.close());
    }
}

#[relm4::component(pub(crate))]
impl Component for ModpackPage {
    type Init = PageInit<(Rc<Shell>, PathBuf, Vec<String>, PathBuf)>;
    type Input = ModpackMsg;
    type Output = ();
    type CommandOutput = ModpackCmd;

    view! {
        gtk::Stack {
            set_vexpand: true,
            set_hexpand: true,

            add_named[Some("loading")] = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 8,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,
                set_hexpand: true,
                set_vexpand: true,

                adw::Spinner {
                    set_valign: gtk::Align::Center,
                },
                gtk::Label {
                    set_use_markup: false,
                    #[watch]
                    set_label: &model.resolving_label(),
                },
            },

            add_named[Some("failed")] = &adw::StatusPage {
                set_icon_name: Some("dialog-error-symbolic"),
                set_title: "解析整合包失败",
                #[watch]
                set_description: model.error_markup().as_deref(),
            },

            add_named[Some("content")] = &gtk::ScrolledWindow {
                set_hscrollbar_policy: gtk::PolicyType::Never,
                set_vexpand: true,

                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 18,
                    set_margin_all: 18,

                    #[local_ref]
                    summary_widget -> gtk::Box {},

                    gtk::ListBox {
                        add_css_class: "boxed-list",
                        set_selection_mode: gtk::SelectionMode::None,

                        adw::ActionRow {
                            set_title: "整合包",
                            set_use_markup: false,
                            #[watch]
                            set_subtitle: &model.pack_subtitle(),
                        },
                        adw::ActionRow {
                            set_title: "Minecraft",
                            set_use_markup: false,
                            #[watch]
                            set_subtitle: &model.minecraft_subtitle(),
                        },
                        adw::ActionRow {
                            set_title: "文件",
                            set_use_markup: false,
                            #[watch]
                            set_subtitle: &model.files_subtitle(),
                        },
                    },
                },
            },

            #[watch]
            set_visible_child_name: model.stack_page(),
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let PageInit {
            tab,
            args: (shell, root_path, categories, path),
        } = init;
        tab.set_icon_name("folder-download-symbolic");
        let page_toast = PageToast::new(&root_widget);
        let config = config_store::store().config();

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
                } => ModpackMsg::Install {
                    name,
                    category,
                    icon,
                },
                SummaryOut::NameChanged(name) => ModpackMsg::NameChanged(name),
            });
        let summary_widget = summary.widget().clone();

        tab.set_title(&install_tab_title(""));
        let model = ModpackPage {
            tab,
            shell,
            page_toast,
            config,
            root_path,
            summary,
            state: PackState::Resolving { path: path.clone() },
            generation: 0,
            name: String::new(),
        };
        let widgets = view_output!();
        sender.input(ModpackMsg::FilePicked(path));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            ModpackMsg::FilePicked(path) => self.start_resolve(path, &sender),
            ModpackMsg::NameChanged(name) => {
                self.name = name;
                self.tab.set_title(&install_tab_title(&self.name));
                if self.name.trim().is_empty()
                    && let PackState::Ready { pack, .. } = &self.state
                {
                    let _ = self
                        .summary
                        .sender()
                        .send(SummaryIn::SetAutoName(pack.suggested_name()));
                }
            }
            ModpackMsg::Install {
                name,
                category,
                icon,
            } => self.install(name, category, icon),
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        let ModpackCmd::Resolved { generation, result } = message;
        if generation != self.generation {
            return;
        }
        match result {
            Ok(pack) => {
                let icon = match &pack.icon {
                    Some(bytes) => InstanceIcon::Bytes(bytes.clone()),
                    None => {
                        let loaders: Vec<LoaderKind> =
                            pack.loaders.iter().map(|loader| loader.kind).collect();
                        InstanceIcon::Asset(IconKind::auto(Some("release"), &loaders))
                    }
                };
                let _ = self.summary.sender().send(SummaryIn::SetAutoIcon(icon));
                let _ = self
                    .summary
                    .sender()
                    .send(SummaryIn::SetAutoName(pack.suggested_name()));
                let _ = self.summary.sender().send(SummaryIn::SetReady(true));
                self.state = PackState::Ready {
                    pack: Arc::new(pack),
                };
            }
            Err(message) => {
                let _ = self.summary.sender().send(SummaryIn::SetReady(false));
                self.state = PackState::Failed { message };
            }
        }
    }
}

impl Page for ModpackPage {
    type Args = (Rc<Shell>, PathBuf, Vec<String>, PathBuf);
}

#[cfg(test)]
mod tests {
    use super::install_tab_title;

    #[test]
    fn tab_title_has_install_prefix() {
        assert_eq!(install_tab_title(""), "安装 新实例");
        assert_eq!(install_tab_title("Pack"), "安装 Pack");
    }
}
