//! 导入整合包模态对话框：解析本地归档或在线下载的整合包，填写实例信息并提交安装。
//!
//! 本地导入与在线整合包浏览共用本对话框；在线下载的临时归档通过 `cleanup_dir` 在取消时
//! 立即清理，安装时交给 `PostInstall` 在安装任务结束后清理。

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{Providers, effective_api_key};
use dmcl_install::LoaderKind;
use dmcl_modpack::{Modpack, ModpackOrigin, resolve_local};

use crate::app::{ConfigRef, Shell, config_store};
use crate::dialog_scroll_content;
use crate::pages::download::common::instance_summary::{
    InstanceSummary, SummaryIn, SummaryInit, SummaryOut,
};
use crate::pages::download::common::post_install::{self, PostInstallInit};
use crate::widgets::instance_icon::{IconChoice, IconKind, InstanceIcon};
use crate::widgets::online_icon::{icon_cache, load_icon};

/// 导入对话框的初始化参数。
pub(crate) struct ModpackImportInit {
    pub(crate) shell: Rc<Shell>,
    pub(crate) root_path: PathBuf,
    pub(crate) categories: Vec<String>,
    pub(crate) path: PathBuf,
    /// 在线下载的临时归档目录；`None` 表示用户本地文件，不清理。
    pub(crate) cleanup_dir: Option<PathBuf>,
    /// 在线整合包浏览页选中的项目图标地址；本地导入为 `None`。
    pub(crate) icon_url: Option<String>,
    /// 在线整合包浏览页选中的平台项目与版本；本地导入为 `None`。
    pub(crate) origin: Option<ModpackOrigin>,
}

/// 文件解析状态。
enum PackState {
    Resolving { path: PathBuf },
    Ready { pack: Arc<Modpack> },
    Failed { message: String },
}

#[derive(Debug)]
pub(crate) enum ModpackImportMsg {
    FilePicked(PathBuf),
    NameChanged(String),
    Install {
        name: String,
        category: String,
        icon: IconChoice,
    },
    Closed,
}

#[derive(Debug)]
pub(crate) enum ModpackImportCmd {
    Resolved {
        generation: u64,
        result: Result<Modpack, String>,
        icon: Option<Vec<u8>>,
    },
}

#[derive(Debug)]
pub(crate) enum ModpackImportOut {
    Submitted,
    Closed,
}

pub(crate) struct ModpackImportDialog {
    shell: Rc<Shell>,
    config: ConfigRef,
    root_path: PathBuf,
    summary: Controller<InstanceSummary>,
    state: PackState,
    generation: u64,
    name: String,
    error: Option<String>,
    submitted: bool,
    cleanup_dir: Option<PathBuf>,
    icon_url: Option<String>,
    origin: Option<ModpackOrigin>,
}

fn install_title(name: &str) -> String {
    if name.trim().is_empty() {
        "安装 新实例".to_string()
    } else {
        format!("安装 {name}")
    }
}

impl ModpackImportDialog {
    fn title(&self) -> String {
        install_title(&self.name)
    }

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
        self.error = None;
        self.state = PackState::Resolving { path: path.clone() };
        let _ = self.summary.sender().send(SummaryIn::SetReady(false));

        let (source, api_key) = {
            let config = self.config.read();
            let source = config.download_source();
            let api_key =
                effective_api_key(config.download.curseforge_api_key()).map(str::to_string);
            (source, api_key)
        };
        let icon_url = self.icon_url.clone();
        let icon_source = source.clone();
        let providers = Arc::new(Providers::new(source, api_key.as_deref()));
        sender.oneshot_command(async move {
            let resolve = async move {
                resolve_local(&path, &providers)
                    .await
                    .map_err(|err| format!("{err:#}"))
            };
            let icon = async move {
                match icon_url {
                    Some(url) => load_icon(&icon_source, &icon_cache(), &url)
                        .await
                        .map(|texture| texture.save_to_png_bytes().to_vec()),
                    None => None,
                }
            };
            let (result, icon) = tokio::join!(resolve, icon);
            ModpackImportCmd::Resolved {
                generation,
                result,
                icon,
            }
        });
    }

    fn install(
        &mut self,
        name: String,
        category: String,
        icon: IconChoice,
        sender: &ComponentSender<Self>,
        root: &adw::Dialog,
    ) {
        self.error = None;
        let PackState::Ready { pack } = &self.state else {
            self.error = Some("请先选择并解析整合包文件".to_string());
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
                self.error = Some(format!("无法安装：{err:#}"));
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
            cleanup_dir: self.cleanup_dir.take(),
        });
        self.submitted = true;
        let _ = sender.output(ModpackImportOut::Submitted);
        root.close();
    }
}

impl Drop for ModpackImportDialog {
    fn drop(&mut self) {
        if let Some(dir) = self.cleanup_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[relm4::component(pub(crate))]
impl Component for ModpackImportDialog {
    type Init = ModpackImportInit;
    type Input = ModpackImportMsg;
    type Output = ModpackImportOut;
    type CommandOutput = ModpackImportCmd;

    view! {
        adw::Dialog {
            #[watch]
            set_title: &model.title(),
            set_content_width: 720,
            set_content_height: 640,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(ModpackImportMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Stack {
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

                        dialog_scroll_content(18) {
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

                            gtk::Label {
                                add_css_class: "error",
                                set_use_markup: false,
                                set_wrap: true,
                                set_xalign: 0.0,
                                #[watch]
                                set_label: model.error.as_deref().unwrap_or_default(),
                                #[watch]
                                set_visible: model.error.is_some(),
                            },
                        },
                    },

                    #[watch]
                    set_visible_child_name: model.stack_page(),
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let ModpackImportInit {
            shell,
            root_path,
            categories,
            path,
            cleanup_dir,
            icon_url,
            origin,
        } = init;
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
                } => ModpackImportMsg::Install {
                    name,
                    category,
                    icon,
                },
                SummaryOut::NameChanged(name) => ModpackImportMsg::NameChanged(name),
            });
        let summary_widget = summary.widget().clone();
        let model = ModpackImportDialog {
            shell,
            config,
            root_path,
            summary,
            state: PackState::Resolving { path: path.clone() },
            generation: 0,
            name: String::new(),
            error: None,
            submitted: false,
            cleanup_dir,
            icon_url,
            origin,
        };
        let widgets = view_output!();
        let parent = relm4::main_adw_application().active_window();
        glib::idle_add_local_once(move || {
            root.present(parent.as_ref());
        });
        sender.input(ModpackImportMsg::FilePicked(path));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            ModpackImportMsg::FilePicked(path) => self.start_resolve(path, &sender),
            ModpackImportMsg::NameChanged(name) => {
                self.name = name;
                if self.name.trim().is_empty()
                    && let PackState::Ready { pack, .. } = &self.state
                {
                    let _ = self
                        .summary
                        .sender()
                        .send(SummaryIn::SetAutoName(pack.suggested_name()));
                }
            }
            ModpackImportMsg::Install {
                name,
                category,
                icon,
            } => self.install(name, category, icon, &sender, root),
            ModpackImportMsg::Closed => {
                if !self.submitted
                    && let Some(dir) = self.cleanup_dir.take()
                {
                    let _ = std::fs::remove_dir_all(dir);
                }
                let _ = sender.output(ModpackImportOut::Closed);
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        let ModpackImportCmd::Resolved {
            generation,
            result,
            icon,
        } = message;
        if generation != self.generation {
            return;
        }
        match result {
            Ok(mut pack) => {
                pack.origin = self.origin.clone();
                let icon = match icon {
                    Some(bytes) => {
                        pack.icon = Some(bytes.clone());
                        InstanceIcon::Bytes(bytes)
                    }
                    None => match &pack.icon {
                        Some(bytes) => InstanceIcon::Bytes(bytes.clone()),
                        None => {
                            let loaders: Vec<LoaderKind> =
                                pack.loaders.iter().map(|loader| loader.kind).collect();
                            InstanceIcon::Asset(IconKind::auto(Some("release"), &loaders))
                        }
                    },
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

#[cfg(test)]
mod tests {
    use super::install_title;

    #[test]
    fn dialog_title_has_install_prefix() {
        assert_eq!(install_title(""), "安装 新实例");
        assert_eq!(install_title("Pack"), "安装 Pack");
    }
}
