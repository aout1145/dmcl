//! 首选项里的「Minecraft 目录」分类：列表、对话框与配置写入。
//!
//! 名称和路径只写配置：主页按名字常驻，重启 Dacite 后才会按新配置重建。

mod dialog;
mod state;

use std::path::PathBuf;
use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::Config;
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::settings::common::drag_list;

use self::dialog::{RootDialog, RootDialogInit, RootDialogOut};
use self::state::RootDialogMode;

/// 「Minecraft 目录」分类收到的消息。
#[derive(Debug)]
pub(crate) enum DirectoryMsg {
    /// 共享配置变了：重新读取根目录。
    ConfigChanged,
    /// 打开添加目录的对话框。
    Add,
    /// 打开某个目录的编辑对话框。
    Edit(String),
    /// 请求删除某个目录（先弹确认框）。
    Remove(String),
    /// 确认框里点了删除。
    RemoveConfirmed(String),
    /// 把某个目录设为默认。
    SetDefault(String),
    /// 拖动排序。
    MoveRoot(drag_list::DragMove),
    /// 添加 / 编辑对话框确认后的结果；`original` 为空表示新增。
    SaveRoot {
        original: Option<String>,
        name: String,
        path: PathBuf,
    },
    /// 添加 / 编辑对话框完全关闭。
    DialogClosed,
}

pub(crate) struct DirectoryPage {
    config: ConfigRef,
    shell: Rc<Shell>,
    /// 页面级提示：只有首选项可见时才显示。
    page_toast: PageToast,
    /// 每个根目录一行，末尾固定一行「添加目录」；由配置顺序决定先后。
    roots: FactoryVecDeque<RootRow>,
    /// 当前打开的添加 / 编辑对话框；同一时间只允许一个。
    dialog: Option<Controller<RootDialog>>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for DirectoryPage {
    type Init = Rc<Shell>;
    type Input = DirectoryMsg;
    type Output = ();

    view! {
        adw::PreferencesPage {
            #[local_ref]
            roots_group -> adw::PreferencesGroup {},
        }
    }

    fn init(
        shell: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let config = config_store::store().config();
        config.subscribe(sender.input_sender(), |_| DirectoryMsg::ConfigChanged);
        let group = adw::PreferencesGroup::builder()
            .title("Minecraft 目录")
            .description("管理启动器使用的 Minecraft 目录。部分修改将在下次打开启动器时生效。")
            .build();
        let roots = FactoryVecDeque::builder().launch(group).forward(
            sender.input_sender(),
            |out| match out {
                RootRowOut::Add => DirectoryMsg::Add,
                RootRowOut::Edit(name) => DirectoryMsg::Edit(name),
                RootRowOut::Remove(name) => DirectoryMsg::Remove(name),
                RootRowOut::SetDefault(name) => DirectoryMsg::SetDefault(name),
                RootRowOut::Move(mv) => DirectoryMsg::MoveRoot(mv),
            },
        );

        let mut model = DirectoryPage {
            config,
            shell,
            page_toast: PageToast::new(&root_widget),
            roots,
            dialog: None,
        };
        let roots_group = model.roots.widget();
        let widgets = view_output!();
        model.reload();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            DirectoryMsg::ConfigChanged => self.reload(),
            DirectoryMsg::Add => {
                self.open_dialog(RootDialogMode::Add, PathBuf::new(), sender.input_sender())
            }
            DirectoryMsg::Edit(name) => {
                let Some(path) = self.path_of(&name) else {
                    return;
                };
                self.open_dialog(RootDialogMode::Edit(name), path, sender.input_sender());
            }
            DirectoryMsg::Remove(name) => confirm_remove(&name, sender.input_sender().clone()),
            DirectoryMsg::RemoveConfirmed(name) => {
                self.update_config(|config| config.minecraft.remove_root(&name));
                self.reload();
            }
            DirectoryMsg::SetDefault(name) => {
                {
                    let config = self.config.read();
                    if config
                        .minecraft
                        .default_root_name()
                        .is_ok_and(|default| default == name)
                    {
                        return;
                    }
                }
                self.update_config(|config| config.minecraft.select_default(&name));
                self.reload();
            }
            DirectoryMsg::MoveRoot(mv) => self.move_root(mv),
            DirectoryMsg::SaveRoot {
                original,
                name,
                path,
            } => {
                self.update_config(move |config| match &original {
                    Some(old) => {
                        config.minecraft.rename_root(old, &name)?;
                        config.minecraft.set_root_path(&name, path)
                    }
                    None => config.minecraft.add_root(&name, path),
                });
                self.reload();
            }
            DirectoryMsg::DialogClosed => self.dialog = None,
        }
    }
}

impl DirectoryPage {
    /// 按共享配置重建行；配置顺序就是行的顺序，添加按钮始终留在最后。
    fn reload(&mut self) {
        let (roots, default) = {
            let config = self.config.read();
            (
                config.minecraft.roots(),
                config
                    .minecraft
                    .default_root_name()
                    .unwrap_or_default()
                    .to_string(),
            )
        };

        let mut guard = self.roots.guard();
        guard.clear();
        for (name, path) in roots {
            let is_default = name == default;
            guard.push_back(RootRowInit::Root {
                name,
                path,
                is_default,
            });
        }
        guard.push_back(RootRowInit::Add);
    }

    /// 打开添加 / 编辑对话框；同一时间只允许一个。
    fn open_dialog(
        &mut self,
        mode: RootDialogMode,
        initial_path: PathBuf,
        input: &relm4::Sender<DirectoryMsg>,
    ) {
        if self.dialog.is_some() {
            return;
        }
        let init = RootDialogInit {
            mode,
            initial_path,
            roots: self.root_entries(),
        };
        let dialog = RootDialog::builder()
            .launch(init)
            .forward(input, |out| match out {
                RootDialogOut::Save {
                    original,
                    name,
                    path,
                } => DirectoryMsg::SaveRoot {
                    original,
                    name,
                    path,
                },
                RootDialogOut::Closed => DirectoryMsg::DialogClosed,
            });
        self.dialog = Some(dialog);
    }

    /// 按拖动落点把源目录放到目标目录前或后。
    fn move_root(&mut self, mv: drag_list::DragMove) {
        let drag_list::DragMove {
            from,
            target,
            after,
        } = mv;
        if from == target {
            return;
        }

        let (from_index, target_index) = {
            let config = self.config.read();
            let names: Vec<String> = config
                .minecraft
                .roots()
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            let Some(from_index) = names.iter().position(|name| name == &from) else {
                return;
            };
            let Some(target_index) = names.iter().position(|name| name == &target) else {
                return;
            };
            (from_index, target_index)
        };

        let to = drag_list::moved_index(from_index, target_index, after);
        if to == from_index {
            return;
        }

        self.update_config(|config| config.minecraft.move_root(&from, to));
        self.reload();
    }

    /// 当前根目录（名字 + 已展开的路径），供对话框校验重名 / 重复路径。
    fn root_entries(&self) -> Vec<(String, PathBuf)> {
        self.config.read().minecraft.roots()
    }

    /// 配置里保存的原始路径，供编辑对话框原样显示。
    fn path_of(&self, name: &str) -> Option<PathBuf> {
        self.config
            .read()
            .minecraft
            .roots
            .iter()
            .find(|root| root.name == name)
            .map(|root| root.path.clone())
    }

    /// 改配置并异步落盘；失败时在页面上提示。
    fn update_config(&self, f: impl FnOnce(&mut Config) -> anyhow::Result<()>) {
        let mut error = None;
        let shell = self.shell.clone();
        let page_toast = self.page_toast.clone();
        config_store::store().update(
            |config| {
                if let Err(err) = f(config) {
                    error = Some(err);
                }
            },
            move |err| shell.page_toast(&page_toast, &format!("保存配置失败：{err:#}")),
        );
        if let Some(err) = error {
            self.shell
                .page_toast(&self.page_toast, &format!("无法修改目录：{err:#}"));
        }
    }
}

/// 删除前的确认框。
fn confirm_remove(name: &str, input: relm4::Sender<DirectoryMsg>) {
    let title = format!("删除「{name}」？");
    let dialog = adw::AlertDialog::new(Some(&title), Some("删除将在下次打开启动器时完全生效。"));
    dialog.set_heading_use_markup(false);
    dialog.set_body_use_markup(false);
    dialog.add_response("cancel", "取消");
    dialog.add_response("delete", "删除");
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let name = name.to_string();
    dialog.connect_response(None, move |_, response| {
        if response == "delete" {
            let _ = input.send(DirectoryMsg::RemoveConfirmed(name.clone()));
        }
    });

    let parent = relm4::main_adw_application().active_window();
    dialog.present(parent.as_ref());
}

/// 一行根目录，或列表末尾固定的「添加目录」行。
enum RootRowInit {
    Root {
        name: String,
        path: PathBuf,
        is_default: bool,
    },
    Add,
}

/// 根目录行发出的动作；直接带上名字，避免列表顺序变化后索引失效。
#[derive(Debug)]
pub(super) enum RootRowOut {
    Add,
    Edit(String),
    Remove(String),
    SetDefault(String),
    Move(drag_list::DragMove),
}

#[derive(Debug)]
enum RootRowMsg {
    Activated,
    Edit,
    Remove,
    SetDefault,
    Move(drag_list::DragMove),
}

/// 一个根目录行：名称、路径和是否默认；末尾的添加行复用同一个行组件。
struct RootRow {
    name: Option<String>,
    path: Option<PathBuf>,
    is_default: bool,
}

impl RootRow {
    fn is_add(&self) -> bool {
        self.name.is_none()
    }

    fn title(&self) -> &str {
        self.name.as_deref().unwrap_or("添加目录")
    }

    fn subtitle(&self) -> String {
        self.path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default()
    }
}

#[relm4::factory(pub(super))]
impl FactoryComponent for RootRow {
    type Init = RootRowInit;
    type Input = RootRowMsg;
    type Output = RootRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            // 目录名和路径由用户输入，不能按 Pango 标记解析。
            set_use_markup: false,
            #[watch]
            set_title: self.title(),
            #[watch]
            set_subtitle: &self.subtitle(),
            #[watch]
            set_activatable: self.is_add(),

            connect_activated[sender] => move |_| {
                sender.input(RootRowMsg::Activated);
            },

            #[name(drag_handle)]
            add_prefix = &gtk::Image {
                #[watch]
                set_icon_name: Some(if self.is_add() {
                    "list-add-symbolic"
                } else {
                    "list-drag-handle-symbolic"
                }),
            },

            add_suffix = &gtk::Button {
                #[watch]
                set_visible: !self.is_add(),
                #[watch]
                set_icon_name: if self.is_default { "starred-symbolic" } else { "non-starred-symbolic" },
                #[watch]
                set_tooltip_text: Some(if self.is_default { "默认目录" } else { "设为默认" }),
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(RootRowMsg::SetDefault);
                },
            },

            add_suffix = &gtk::Button {
                #[watch]
                set_visible: !self.is_add(),
                set_icon_name: "document-edit-symbolic",
                set_tooltip_text: Some("编辑"),
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(RootRowMsg::Edit);
                },
            },

            add_suffix = &gtk::Button {
                #[watch]
                set_visible: !self.is_add(),
                set_icon_name: "user-trash-symbolic",
                set_tooltip_text: Some("删除"),
                add_css_class: "flat",
                add_css_class: "error",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(RootRowMsg::Remove);
                },
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        match init {
            RootRowInit::Root {
                name,
                path,
                is_default,
            } => Self {
                name: Some(name),
                path: Some(path),
                is_default,
            },
            RootRowInit::Add => Self {
                name: None,
                path: None,
                is_default: false,
            },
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
        if let Some(name) = &self.name {
            let input = sender.input_sender().clone();
            drag_list::attach(
                root.upcast_ref(),
                &widgets.drag_handle,
                name.clone(),
                move |mv| {
                    let _ = input.send(RootRowMsg::Move(mv));
                },
            );
        }
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            RootRowMsg::Activated => {
                if self.is_add() {
                    let _ = sender.output(RootRowOut::Add);
                }
            }
            RootRowMsg::Edit => {
                if let Some(name) = &self.name {
                    let _ = sender.output(RootRowOut::Edit(name.clone()));
                }
            }
            RootRowMsg::Remove => {
                if let Some(name) = &self.name {
                    let _ = sender.output(RootRowOut::Remove(name.clone()));
                }
            }
            RootRowMsg::SetDefault => {
                if let Some(name) = &self.name {
                    let _ = sender.output(RootRowOut::SetDefault(name.clone()));
                }
            }
            RootRowMsg::Move(mv) => {
                let _ = sender.output(RootRowOut::Move(mv));
            }
        }
    }
}
