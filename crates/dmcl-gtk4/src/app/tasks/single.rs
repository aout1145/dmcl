//! 单个任务状态对话框：只展示指定任务的内容状态。
//!
//! 任务名作为对话框标题，取消 / 关闭按钮放在对话框自己的底栏；正文复用完整的任务内容
//! 组件（失败原因、步骤明细、进度与日志）。它不自己管理任务生命周期，事件和结果由
//! [`super::TaskCenter`] 转发；关闭对话框只是收起，不取消任务。成功后自动关闭，
//! 失败 / 取消时保留窗口供查看。

use dmcl_task::TaskEvent;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::app::main_window;
use crate::{set_dialog_bottom_margins, set_dialog_scroll_margins};

use super::task_content::{TaskContent, TaskContentMsg};
use super::task_view::{TaskOutcome, TaskStatus};

pub(crate) struct SingleTaskDialogInit {
    pub(crate) id: u64,
    pub(crate) name: String,
}

/// 单任务对话框发给任务中心的消息。
#[derive(Debug)]
pub(crate) enum SingleTaskDialogOut {
    Closed { id: u64 },
    Cancel { id: u64 },
}

/// 单任务对话框收到的消息。
#[derive(Debug)]
pub(crate) enum SingleTaskDialogMsg {
    Event(TaskEvent),
    Finished(TaskOutcome),
    CancelRequested,
    Action,
    Closed,
}

pub(crate) struct SingleTaskDialog {
    dialog: adw::Dialog,
    id: u64,
    name: String,
    status: TaskStatus,
    content: Controller<TaskContent>,
}

/// 底栏右下角按钮在不同任务状态下的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogAction {
    Cancel,
    Canceling,
    Close,
}

impl DialogAction {
    fn label(self) -> &'static str {
        match self {
            Self::Cancel => "取消",
            Self::Canceling => "正在取消…",
            Self::Close => "关闭",
        }
    }

    fn enabled(self) -> bool {
        self != Self::Canceling
    }
}

fn action_for_status(status: TaskStatus) -> DialogAction {
    match status {
        TaskStatus::Running => DialogAction::Cancel,
        TaskStatus::Canceling => DialogAction::Canceling,
        TaskStatus::Done | TaskStatus::Cancelled | TaskStatus::Failed => DialogAction::Close,
    }
}

impl SingleTaskDialog {
    fn action(&self) -> DialogAction {
        action_for_status(self.status)
    }

    fn action_label(&self) -> &'static str {
        self.action().label()
    }

    fn action_enabled(&self) -> bool {
        self.action().enabled()
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for SingleTaskDialog {
    type Init = SingleTaskDialogInit;
    type Input = SingleTaskDialogMsg;
    type Output = SingleTaskDialogOut;

    view! {
        adw::Dialog {
            set_title: model.name.as_str(),
            set_follows_content_size: true,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(SingleTaskDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_vexpand: true,

                    gtk::ScrolledWindow {
                        // follows-content-size 会忽略 content_width，用最小宽度固定对话框宽度。
                        set_size_request: (480, -1),
                        set_vexpand: true,
                        set_hscrollbar_policy: gtk::PolicyType::Never,
                        set_propagate_natural_height: true,
                        set_max_content_height: 480,

                        #[local_ref]
                        content_widget -> gtk::Box {},
                    },

                    #[name(actions)]
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_halign: gtk::Align::End,

                        append = &gtk::Button {
                            #[watch]
                            set_label: model.action_label(),
                            #[watch]
                            set_sensitive: model.action_enabled(),
                            connect_clicked[sender] => move |_| {
                                sender.input(SingleTaskDialogMsg::Action);
                            },
                        },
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
        let content = TaskContent::builder().launch(()).detach();
        let content_widget = content.widget().clone();
        set_dialog_scroll_margins(&content_widget);
        let model = SingleTaskDialog {
            dialog: root.clone(),
            id: init.id,
            name: init.name,
            status: TaskStatus::Running,
            content,
        };
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.actions);
        // 单任务对话框在任务中心处理 Start 时同步创建，主窗口已存在；不能延后到 idle，
        // 否则很快完成的任务可能在 present 之前就执行成功后的 close，导致对话框仍被显示。
        if let Some(window) = main_window() {
            root.present(Some(&window));
        }
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            SingleTaskDialogMsg::Event(event) => {
                self.status = self.status.on_event(&event);
                let _ = self.content.sender().send(TaskContentMsg::Event(event));
            }
            SingleTaskDialogMsg::Finished(outcome) => {
                let succeeded = matches!(outcome, TaskOutcome::Succeeded);
                self.status = self.status.on_finish(&outcome);
                let _ = self.content.sender().send(TaskContentMsg::Finish(outcome));
                if succeeded {
                    let _ = self.dialog.close();
                }
            }
            SingleTaskDialogMsg::CancelRequested => {
                self.status = self.status.on_cancel_request();
                let _ = self.content.sender().send(TaskContentMsg::RequestCancel);
            }
            SingleTaskDialogMsg::Action => match self.action() {
                DialogAction::Cancel => {
                    let _ = sender.output(SingleTaskDialogOut::Cancel { id: self.id });
                }
                DialogAction::Canceling => {}
                DialogAction::Close => {
                    let _ = self.dialog.close();
                }
            },
            SingleTaskDialogMsg::Closed => {
                let _ = sender.output(SingleTaskDialogOut::Closed { id: self.id });
            }
        }
    }
}
