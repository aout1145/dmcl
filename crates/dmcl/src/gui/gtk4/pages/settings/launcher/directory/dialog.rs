//! 添加 / 编辑 Minecraft 目录的模态对话框组件。
//!
//! 输入、校验、路径规范化与提示都在 [`RootDialogState`]；这里只负责把界面事件发给
//! 状态机、执行保存、文件选择与关闭动作。

use std::path::PathBuf;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gio;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::{PendingText, set_dialog_bottom_margins};

use super::state::{RootDialogAction, RootDialogMode, RootDialogState};

const PATH_STYLE_LABELS: [&str; 2] = ["绝对路径", "相对路径"];

/// 对话框的初始化快照。
pub(super) struct RootDialogInit {
    pub(super) mode: RootDialogMode,
    pub(super) initial_path: PathBuf,
    pub(super) roots: Vec<(String, PathBuf)>,
}

/// 对话框的输出：保存时带回输入结果，关闭时通知父页面释放控制器。
#[derive(Debug)]
pub(super) enum RootDialogOut {
    Save {
        original: Option<String>,
        name: String,
        path: PathBuf,
    },
    Closed,
}

#[derive(Debug)]
pub(super) enum RootDialogMsg {
    NameChanged(String),
    PathChanged(String),
    StyleChanged(u32),
    FocusLeft,
    Browse,
    FolderPicked(PathBuf),
    Submit,
    Cancel,
    Closed,
}

pub(super) struct RootDialog {
    state: RootDialogState,
    /// 仅程序改写路径时回填输入框。
    pending_path: PendingText,
}

#[relm4::component(pub(super))]
impl Component for RootDialog {
    type Init = RootDialogInit;
    type Input = RootDialogMsg;
    type Output = RootDialogOut;
    type CommandOutput = ();

    view! {
        adw::Dialog {
            set_title: model.state.title(),
            set_content_width: 460,
            set_content_height: 320,
            connect_closed[sender] => move |_| {
                sender.input(RootDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    set_show_start_title_buttons: false,
                    set_show_end_title_buttons: false,

                    pack_start = &gtk::Button::with_label("取消") {
                        connect_clicked[sender] => move |_| {
                            sender.input(RootDialogMsg::Cancel);
                        },
                    },

                    pack_end = &gtk::Button::with_label(model.state.confirm_label()) {
                        add_css_class: "suggested-action",
                        #[watch]
                        set_sensitive: model.state.can_submit(),
                        connect_clicked[sender] => move |_| {
                            sender.input(RootDialogMsg::Submit);
                        },
                    },
                },

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,

                    append = &adw::PreferencesPage {
                        set_vexpand: true,

                        add = &adw::PreferencesGroup {
                            add = &adw::EntryRow {
                                set_title: "目录名称",
                                set_text: model.state.name_text(),

                                connect_changed[sender] => move |row| {
                                    sender.input(RootDialogMsg::NameChanged(row.text().to_string()));
                                },

                                connect_apply[sender] => move |_| {
                                    sender.input(RootDialogMsg::Submit);
                                },
                            },

                            #[name(path_row)]
                            add = &adw::EntryRow {
                                set_title: "目录路径",
                                #[track = "model.pending_path.is_pending()"]
                                #[block_signal(path_handler)]
                                set_text: model.pending_path.text(),

                                connect_changed[sender] => move |row| {
                                    sender.input(RootDialogMsg::PathChanged(row.text().to_string()));
                                } @path_handler,

                                connect_apply[sender] => move |_| {
                                    sender.input(RootDialogMsg::Submit);
                                },

                                add_suffix = &gtk::Button {
                                    set_icon_name: "folder-open-symbolic",
                                    set_tooltip_text: Some("选择目录"),
                                    add_css_class: "flat",
                                    set_valign: gtk::Align::Center,
                                    connect_clicked[sender] => move |_| {
                                        sender.input(RootDialogMsg::Browse);
                                    },
                                },
                            },

                            #[name(style_row)]
                            add = &adw::ComboRow {
                                set_title: "路径格式",
                                set_model: Some(&gtk::StringList::new(&PATH_STYLE_LABELS)),
                                #[track = "model.state.style_index() != style_row.selected()"]
                                #[block_signal(style_handler)]
                                set_selected: model.state.style_index(),

                                connect_selected_notify[sender] => move |row| {
                                    sender.input(RootDialogMsg::StyleChanged(row.selected()));
                                } @style_handler,
                            },
                        },
                    },

                    #[name(notice)]
                    append = &gtk::Label {
                        #[watch]
                        set_visible: model.state.notice_visible(),
                        #[watch]
                        set_label: model.state.notice_text(),
                        #[watch]
                        set_css_classes: &model.state.notice_classes(),
                        set_xalign: 0.0,
                        set_wrap: true,
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let RootDialogInit {
            mode,
            initial_path,
            roots,
        } = init;
        let state = RootDialogState::new(mode, initial_path, roots);
        let model = Self {
            pending_path: PendingText::new(state.path_text()),
            state,
        };
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.notice);

        let focus = gtk::EventControllerFocus::new();
        let input = sender.input_sender().clone();
        focus.connect_leave(move |_| {
            let _ = input.send(RootDialogMsg::FocusLeft);
        });
        widgets.path_row.add_controller(focus);

        let parent = relm4::main_adw_application().active_window();
        glib::idle_add_local_once(move || {
            root.present(parent.as_ref());
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        self.pending_path.clear();
        let user_editing_path = matches!(&message, RootDialogMsg::PathChanged(_));
        let previous_path = (!user_editing_path).then(|| self.state.path_text().to_string());
        let action = match message {
            RootDialogMsg::NameChanged(text) => {
                self.state.on_name_changed(text);
                RootDialogAction::None
            }
            RootDialogMsg::PathChanged(text) => {
                self.state.on_path_changed(text);
                RootDialogAction::None
            }
            RootDialogMsg::StyleChanged(index) => {
                self.state.on_style_changed(index);
                RootDialogAction::None
            }
            RootDialogMsg::FocusLeft => {
                self.state.on_focus_left();
                RootDialogAction::None
            }
            RootDialogMsg::Browse => self.state.on_browse(),
            RootDialogMsg::FolderPicked(path) => {
                self.state.on_folder_picked(path);
                RootDialogAction::None
            }
            RootDialogMsg::Submit => self.state.on_submit(),
            RootDialogMsg::Cancel => self.state.on_cancel(),
            RootDialogMsg::Closed => {
                let _ = sender.output(RootDialogOut::Closed);
                return;
            }
        };
        if let Some(previous) = previous_path
            && self.state.path_text() != previous
        {
            self.pending_path.request(self.state.path_text());
        }
        execute_action(action, &sender, root);
    }
}

fn execute_action(
    action: RootDialogAction,
    sender: &ComponentSender<RootDialog>,
    root: &adw::Dialog,
) {
    match action {
        RootDialogAction::None => {}
        RootDialogAction::Save {
            original,
            name,
            path,
        } => {
            let _ = sender.output(RootDialogOut::Save {
                original,
                name,
                path,
            });
            let _ = root.close();
        }
        RootDialogAction::PickFolder { initial } => open_folder_picker(initial, sender),
        RootDialogAction::Close => {
            let _ = root.close();
        }
    }
}

/// 用系统文件夹选择器填路径；结果通过克隆的消息发送者送回，组件关闭后发送失败直接忽略。
fn open_folder_picker(initial: Option<PathBuf>, sender: &ComponentSender<RootDialog>) {
    let dialog = gtk::FileDialog::builder()
        .title("选择目录")
        .accept_label("选择")
        .build();
    if let Some(folder) = initial {
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
    }
    let parent = relm4::main_adw_application().active_window();
    let input = sender.input_sender().clone();
    dialog.select_folder(parent.as_ref(), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            let _ = input.send(RootDialogMsg::FolderPicked(path));
        }
    });
}
