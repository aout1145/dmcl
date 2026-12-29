//! 添加 / 编辑 Java 的模态对话框组件。
//!
//! 输入、探测和校验状态都在 [`JavaDialogState`]；这里只负责把视图事件发给状态机、
//! 执行状态机返回的动作，以及把探测结果作为后台命令处理。

use std::path::PathBuf;

use dmcl_java::JavaDetails;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gio;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::config::JavaInstallation;
use crate::gui::gtk4::pages::settings::common::java_summary;
use crate::gui::gtk4::{PendingText, set_dialog_bottom_margins};

use super::state::{DialogPhase, JavaDialogAction, JavaDialogMode, JavaDialogState};

/// 对话框的输出：保存时带回校验结果，关闭时通知父页面释放控制器。
#[derive(Debug)]
pub(super) enum JavaDialogOut {
    Save {
        original: Option<PathBuf>,
        java: JavaInstallation,
        details: Option<JavaDetails>,
    },
    Closed,
}

/// 对话框收到的消息。
#[derive(Debug)]
pub(super) enum JavaDialogMsg {
    PathChanged(String),
    Apply,
    FocusLeft,
    Browse,
    PathPicked(String),
    Submit,
    Cancel,
    Closed,
}

/// 对话框的后台探测结果。
#[derive(Debug)]
pub(super) enum JavaDialogCmd {
    ProbeFinished {
        generation: u64,
        result: Result<JavaDetails, String>,
    },
}

/// 对话框的初始化快照。
pub(super) struct JavaDialogInit {
    pub(super) mode: JavaDialogMode,
    pub(super) java: Option<JavaInstallation>,
    pub(super) details: Option<JavaDetails>,
    pub(super) javas: Vec<JavaInstallation>,
}

/// 添加 / 编辑 Java 的对话框。
pub(super) struct JavaDialog {
    state: JavaDialogState,
    /// 仅文件选择器回填路径时写回输入框。
    pending_path: PendingText,
}

impl JavaDialog {
    fn notice_visible(&self) -> bool {
        self.state.error().is_some() || !matches!(self.state.phase(), DialogPhase::Idle)
    }

    fn notice_text(&self) -> String {
        if let Some(error) = self.state.error() {
            return error.to_string();
        }
        match self.state.phase() {
            DialogPhase::Probing { .. } => "正在检测 Java…".to_string(),
            DialogPhase::Ready(detected) => match &detected.details {
                Some(details) => java_summary(details),
                None => format!("Java {}", detected.major),
            },
            DialogPhase::Idle => String::new(),
        }
    }

    fn notice_classes(&self) -> Vec<&'static str> {
        if self.state.error().is_some() {
            vec!["error"]
        } else if self.notice_visible() {
            vec!["dim-label"]
        } else {
            Vec::new()
        }
    }
}

#[relm4::component(pub(super))]
impl Component for JavaDialog {
    type Init = JavaDialogInit;
    type Input = JavaDialogMsg;
    type Output = JavaDialogOut;
    type CommandOutput = JavaDialogCmd;

    view! {
        adw::Dialog {
            set_title: model.state.title(),
            set_content_width: 460,
            set_content_height: 300,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(JavaDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    set_show_start_title_buttons: false,
                    set_show_end_title_buttons: false,

                    pack_start = &gtk::Button::with_label("取消") {
                        connect_clicked[sender] => move |_| {
                            sender.input(JavaDialogMsg::Cancel);
                        },
                    },

                    pack_end = &gtk::Button::with_label(model.state.confirm_label()) {
                        add_css_class: "suggested-action",
                        #[watch]
                        set_sensitive: model.state.can_submit(),
                        connect_clicked[sender] => move |_| {
                            sender.input(JavaDialogMsg::Submit);
                        },
                    },
                },

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,

                    append = &adw::PreferencesPage {
                        set_vexpand: true,

                        add = &adw::PreferencesGroup {
                            #[name(path_row)]
                            add = &adw::EntryRow {
                                set_title: "可执行文件",
                                #[track = "model.pending_path.is_pending()"]
                                #[block_signal(path_handler)]
                                set_text: model.pending_path.text(),

                                connect_changed[sender] => move |row| {
                                    sender.input(JavaDialogMsg::PathChanged(row.text().to_string()));
                                } @path_handler,

                                add_suffix = &gtk::Button {
                                    set_icon_name: "document-open-symbolic",
                                    set_tooltip_text: Some("选择 Java 可执行文件"),
                                    add_css_class: "flat",
                                    set_valign: gtk::Align::Center,
                                    connect_clicked[sender] => move |_| {
                                        sender.input(JavaDialogMsg::Browse);
                                    },
                                },

                                connect_apply[sender] => move |_| {
                                    sender.input(JavaDialogMsg::Apply);
                                },
                            },
                        },
                    },

                    #[name(notice)]
                    append = &gtk::Label {
                        #[watch]
                        set_visible: model.notice_visible(),
                        #[watch]
                        set_label: &model.notice_text(),
                        #[watch]
                        set_css_classes: &model.notice_classes(),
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
        let JavaDialogInit {
            mode,
            java,
            details,
            javas,
        } = init;
        let state = JavaDialogState::new(mode, java, details, javas);
        let model = JavaDialog {
            pending_path: PendingText::new(state.path_text()),
            state,
        };
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.notice);

        let focus = gtk::EventControllerFocus::new();
        let input = sender.input_sender().clone();
        focus.connect_leave(move |_| {
            let _ = input.send(JavaDialogMsg::FocusLeft);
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
        let action = match message {
            JavaDialogMsg::PathChanged(text) => self.state.on_path_changed(text),
            JavaDialogMsg::Apply | JavaDialogMsg::Submit => self.state.on_submit(),
            JavaDialogMsg::FocusLeft => self.state.on_focus_left(),
            JavaDialogMsg::Browse => self.state.on_browse(),
            JavaDialogMsg::PathPicked(path) => {
                let previous = self.state.path_text().to_string();
                let action = self.state.on_path_picked(path);
                if self.state.path_text() != previous {
                    self.pending_path.request(self.state.path_text());
                }
                action
            }
            JavaDialogMsg::Cancel => JavaDialogAction::Close,
            JavaDialogMsg::Closed => {
                let _ = sender.output(JavaDialogOut::Closed);
                return;
            }
        };
        execute_action(action, &sender, root);
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        root: &Self::Root,
    ) {
        self.pending_path.clear();
        match message {
            JavaDialogCmd::ProbeFinished { generation, result } => {
                let action = self.state.on_probe_finished(generation, result);
                execute_action(action, &sender, root);
            }
        }
    }
}

fn execute_action(
    action: JavaDialogAction,
    sender: &ComponentSender<JavaDialog>,
    root: &adw::Dialog,
) {
    match action {
        JavaDialogAction::None => {}
        JavaDialogAction::StartProbe { generation, path } => {
            sender.oneshot_command(async move {
                let result = JavaDetails::probe(path)
                    .await
                    .map_err(|err| err.to_string());
                JavaDialogCmd::ProbeFinished { generation, result }
            });
        }
        JavaDialogAction::Save {
            original,
            java,
            details,
        } => {
            let _ = sender.output(JavaDialogOut::Save {
                original,
                java,
                details,
            });
            root.close();
        }
        JavaDialogAction::OpenFilePicker { initial_folder } => {
            open_file_picker(initial_folder, sender);
        }
        JavaDialogAction::Close => {
            root.close();
        }
    }
}

/// 用系统文件选择器填路径；结果通过克隆的消息发送者送回，组件关闭后发送失败直接忽略。
fn open_file_picker(initial_folder: Option<PathBuf>, sender: &ComponentSender<JavaDialog>) {
    let dialog = gtk::FileDialog::builder()
        .title("选择 Java 可执行文件")
        .accept_label("选择")
        .build();
    if let Some(folder) = initial_folder {
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
    }

    let parent = relm4::main_adw_application().active_window();
    let input = sender.input_sender().clone();
    dialog.open(parent.as_ref(), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            let _ = input.send(JavaDialogMsg::PathPicked(path.display().to_string()));
        }
    });
}
