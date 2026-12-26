//! 完整任务列表里的单个任务卡片（工厂组件）。
//!
//! 卡片由两部分组成：本文件负责任务名标题与右上角取消 / 清除按钮，具体的内容状态
//! （失败原因、步骤明细、进度与日志）交给 [`TaskContent`]。

use dmcl_task::TaskEvent;
use relm4::adw;
use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use super::task_content::{TaskContent, TaskContentMsg};
use super::task_view::{TaskOutcome, TaskStatus};

/// 卡片发给任务对话框的消息。
#[derive(Debug)]
pub(crate) enum CardOut {
    /// 点右上角的叉（运行中 = 取消，已结束 = 清除）。
    Close(DynamicIndex),
}

/// 卡片的初始化参数。
pub(crate) struct TaskCardInit {
    pub(crate) id: u64,
    pub(crate) name: String,
}

pub(crate) struct TaskCard {
    /// 任务 id（任务对话框按它分发事件）。
    pub(crate) id: u64,
    name: String,
    status: TaskStatus,
    content: Controller<TaskContent>,
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for TaskCard {
    type Init = TaskCardInit;
    type Input = ();
    type Output = CardOut;
    type CommandOutput = ();
    type ParentWidget = gtk::Box;
    type Index = DynamicIndex;

    view! {
        root = gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            add_css_class: "card",
            set_margin_top: 6,
            set_margin_bottom: 6,

            gtk::Overlay {
                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 6,
                    set_margin_top: 8,
                    set_margin_bottom: 12,
                    set_margin_start: 16,
                    set_margin_end: 16,

                    // 状态图标 + 任务名（右上角留给 overlay 的叉）。
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 6,

                        adw::Spinner {
                            #[watch]
                            set_visible: self.spinner_visible(),
                        },

                        gtk::Image {
                            set_icon_name: Some("object-select-symbolic"),
                            #[watch]
                            set_visible: self.status_icon_visible(),
                            #[watch]
                            set_icon_name: Some(self.status_icon()),
                        },

                        gtk::Label {
                            set_xalign: 0.0,
                            set_hexpand: true,
                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                            set_margin_end: 24,
                            add_css_class: "heading",
                            #[watch]
                            set_label: &self.name,
                        },
                    },

                    #[local_ref]
                    content_widget -> gtk::Box {},
                },

                // 右上角按钮用 overlay 贴住卡片，不受内容内边距影响。
                add_overlay = &gtk::Button {
                    #[watch]
                    set_icon_name: self.close_icon(),
                    set_halign: gtk::Align::End,
                    set_valign: gtk::Align::Start,
                    set_margin_top: 4,
                    set_margin_end: 4,
                    add_css_class: "flat",
                    #[watch]
                    set_tooltip_text: Some(self.close_tooltip()),
                    #[watch]
                    set_sensitive: self.status != TaskStatus::Canceling,
                    connect_clicked[sender, index] => move |_| {
                        let _ = sender.output(CardOut::Close(index.clone()));
                    },
                },
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let content = TaskContent::builder().launch(()).detach();
        Self {
            id: init.id,
            name: init.name,
            status: TaskStatus::Running,
            content,
        }
    }

    fn init_widgets(
        &mut self,
        index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &<Self::ParentWidget as relm4::factory::FactoryView>::ReturnedWidget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let content_widget = self.content.widget().clone();
        let widgets = view_output!();
        widgets
    }
}

impl TaskCard {
    /// 应用一条事件。
    pub fn apply(&mut self, event: &TaskEvent) {
        self.status = self.status.on_event(event);
        let _ = self
            .content
            .sender()
            .send(TaskContentMsg::Event(event.clone()));
    }

    /// 任务结束。
    pub fn finish(&mut self, outcome: TaskOutcome) {
        self.status = self.status.on_finish(&outcome);
        let _ = self.content.sender().send(TaskContentMsg::Finish(outcome));
    }

    /// 请求取消（运行中才生效）。
    pub fn request_cancel(&mut self) {
        self.status = self.status.on_cancel_request();
        let _ = self.content.sender().send(TaskContentMsg::RequestCancel);
    }

    /// 任务名。
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 是否已经结束（成功、失败或被取消）。
    pub fn is_finished(&self) -> bool {
        self.status.is_finished()
    }

    /// 是否成功完成。
    pub fn is_succeeded(&self) -> bool {
        self.status == TaskStatus::Done
    }

    fn spinner_visible(&self) -> bool {
        matches!(self.status, TaskStatus::Running | TaskStatus::Canceling)
    }

    fn status_icon_visible(&self) -> bool {
        self.status.is_finished()
    }

    fn status_icon(&self) -> &'static str {
        match self.status {
            TaskStatus::Done => "object-select-symbolic",
            TaskStatus::Cancelled => "process-stop-symbolic",
            TaskStatus::Failed => "dialog-error-symbolic",
            TaskStatus::Running | TaskStatus::Canceling => "object-select-symbolic",
        }
    }

    fn close_icon(&self) -> &'static str {
        if self.status.is_finished() {
            "window-close-symbolic"
        } else {
            "process-stop-symbolic"
        }
    }

    fn close_tooltip(&self) -> &'static str {
        match self.status {
            TaskStatus::Running => "取消任务",
            TaskStatus::Canceling => "正在取消…",
            TaskStatus::Done | TaskStatus::Cancelled | TaskStatus::Failed => "清除这条记录",
        }
    }
}
