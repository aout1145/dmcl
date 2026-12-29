//! 任务卡片的内容状态部分：失败原因、可展开的步骤明细、进度与日志。
//!
//! 完整任务卡片和单任务状态对话框共用这个组件；任务名标题与右上角操作按钮由各自的
//! 外层组件负责。日志用 `GtkTextView` 只追加新行，展开时滚到最后一行；不确定进度条
//! 需要定时 `pulse()`，两项都放在 `post_view` 里做最小同步。

use std::cell::Cell;
use std::time::Duration;

use dmcl_task::TaskEvent;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use super::step_row::{StepRow, StepRowMsg};
use super::task_view::{StepView, TaskOutcome, TaskState, TaskStatus};

/// 任务内容日志区的样式（全局 CSS）：边框 + 比正文更小的日志字体。
pub(crate) const CSS: &str = "\
.dmcl-task-log { border: 1px solid color-mix(in srgb, currentColor 18%, transparent); border-radius: 6px; }
.dmcl-task-log-text { font-size: 0.8em; }
.dmcl-step-header { font-weight: normal; }
.dmcl-step-title { font-size: 0.88em; font-weight: normal; }";

/// 任务内容组件收到的消息。
#[derive(Debug)]
pub(crate) enum TaskContentMsg {
    Event(TaskEvent),
    Finish(TaskOutcome),
    RequestCancel,
    LogsToggled(bool),
}

/// 一次性的滚动请求；由 `update` 记下、`post_view` 消费。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ScrollRequest {
    #[default]
    Idle,
    Pending,
}

pub(crate) struct TaskContent {
    state: TaskState,
    /// 已经写进 `GtkTextView` 的日志条数，用来只追加新日志。
    logs_rendered: Cell<usize>,
    /// 展开日志区后，等布局完成再滚到最后一行。
    scroll_request: Cell<ScrollRequest>,
    /// 不确定进度条的定时器。
    pulse: Cell<Option<glib::SourceId>>,
    /// Step 行列表。
    steps: FactoryVecDeque<StepRow>,
    /// 上次同步到行控件的快照，避免进度事件也重画所有行。
    step_snapshot: Vec<StepView>,
}

impl TaskContent {
    fn reason_visible(&self) -> bool {
        matches!(
            self.state.status,
            TaskStatus::Failed | TaskStatus::Cancelled
        )
    }

    fn reason_text(&self) -> &str {
        self.state
            .error
            .as_deref()
            .unwrap_or(match self.state.status {
                TaskStatus::Cancelled => "已取消",
                _ => "失败",
            })
    }

    fn reason_classes(&self) -> Vec<&'static str> {
        match self.state.status {
            TaskStatus::Cancelled => vec!["caption", "warning"],
            _ => vec!["caption", "error"],
        }
    }

    fn progress_visible(&self) -> bool {
        matches!(
            self.state.status,
            TaskStatus::Running | TaskStatus::Canceling
        )
    }

    fn progress_info_visible(&self) -> bool {
        self.progress_visible() && !self.state.progress_text().is_empty()
    }

    /// Step 行用嵌套 FactoryVecDeque 同步；只有计数真的变化时才改行。
    fn sync_steps(&mut self) {
        let views = self.state.step_views();
        if self.step_snapshot == views {
            return;
        }
        {
            let mut guard = self.steps.guard();
            while guard.len() > views.len() {
                guard.pop_back();
            }
            for view in views[guard.len()..].iter().cloned() {
                guard.push_back(view);
            }
        }
        for (index, view) in views.iter().cloned().enumerate() {
            self.steps.send(index, StepRowMsg::View(view));
        }
        self.step_snapshot = views;
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for TaskContent {
    type Init = ();
    type Input = TaskContentMsg;
    type Output = ();

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_spacing: 6,

            #[local_ref]
            steps_box_widget -> gtk::Box {},

            gtk::Label {
                set_xalign: 0.0,
                set_wrap: true,
                set_wrap_mode: gtk::pango::WrapMode::WordChar,
                set_selectable: true,
                add_css_class: "caption",
                #[watch]
                set_label: model.reason_text(),
                #[watch]
                set_visible: model.reason_visible(),
                #[watch]
                set_css_classes: &model.reason_classes(),
            },

            gtk::Separator {
                set_margin_top: 4,
                set_margin_bottom: 4,
                #[watch]
                set_visible: model.progress_visible(),
            },

            #[name(progress)]
            gtk::ProgressBar {
                set_show_text: false,
                set_hexpand: true,
                set_margin_bottom: 4,
                #[watch]
                set_visible: model.progress_visible(),
                #[track = "model.state.global_fraction().is_some()"]
                set_fraction: model.state.global_fraction().unwrap_or(0.0),
            },

            gtk::Expander {
                set_tooltip_text: Some("日志"),
                connect_expanded_notify[sender] => move |expander| {
                    sender.input(TaskContentMsg::LogsToggled(expander.is_expanded()));
                },

                #[wrap(Some)]
                set_label_widget = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_hexpand: true,

                    gtk::Label {
                        set_hexpand: true,
                        set_xalign: 1.0,
                        add_css_class: "caption",
                        add_css_class: "dim-label",
                        #[watch]
                        set_label: &model.state.progress_text(),
                        #[watch]
                        set_visible: model.progress_info_visible(),
                    },
                },

                #[name(log_scroll)]
                gtk::ScrolledWindow {
                    set_min_content_height: 96,
                    add_css_class: "dmcl-task-log",

                    #[name(log_view)]
                    gtk::TextView {
                        set_editable: false,
                        set_cursor_visible: false,
                        set_monospace: true,
                        set_wrap_mode: gtk::WrapMode::Char,
                        set_top_margin: 6,
                        set_bottom_margin: 6,
                        set_left_margin: 6,
                        set_right_margin: 6,
                        add_css_class: "dmcl-task-log-text",
                    },
                },
            },
        }
    }

    fn init(
        _init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let steps_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        steps_box.set_margin_top(6);
        let steps: FactoryVecDeque<StepRow> = FactoryVecDeque::builder().launch(steps_box).detach();
        let model = TaskContent {
            state: TaskState::new(),
            logs_rendered: Cell::new(0),
            scroll_request: Cell::new(ScrollRequest::Idle),
            pulse: Cell::new(None),
            steps,
            step_snapshot: Vec::new(),
        };
        let steps_box_widget = model.steps.widget().clone();
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            TaskContentMsg::Event(event) => {
                self.state.apply(&event);
                self.sync_steps();
            }
            TaskContentMsg::Finish(outcome) => {
                self.state.finish(outcome);
                self.sync_steps();
            }
            TaskContentMsg::RequestCancel => {
                self.state.request_cancel();
                self.sync_steps();
            }
            TaskContentMsg::LogsToggled(expanded) => {
                if expanded {
                    self.scroll_request.set(ScrollRequest::Pending);
                }
            }
        }
    }

    /// `update_view` 之后同步日志文本和 pulse 定时器。
    fn post_view() {
        // 只把新增日志追加到缓冲区。
        let buffer = widgets.log_view.buffer();
        let rendered = model.logs_rendered.get();
        if rendered < model.state.logs.len() {
            if rendered == 0 {
                buffer.set_text(&model.state.logs_text());
            } else {
                let appended = model.state.logs[rendered..].join("\n");
                let mut end = buffer.end_iter();
                buffer.insert(&mut end, "\n");
                buffer.insert(&mut end, &appended);
            }
            model.logs_rendered.set(model.state.logs.len());
        }

        // 展开时等布局完成再滚到最后一行。
        if model.scroll_request.replace(ScrollRequest::Idle) == ScrollRequest::Pending {
            let adjustment = widgets.log_scroll.vadjustment();
            glib::idle_add_local_once(move || {
                adjustment.set_value(
                    (adjustment.upper() - adjustment.page_size()).max(adjustment.lower()),
                );
            });
        }

        // 只有「运行中 + 仍有任务 + 没有确定进度」才需要 pulse 定时器。
        let mut pulse = model.pulse.take();
        if model.state.wants_pulse() {
            if pulse.is_none() {
                let progress = widgets.progress.clone();
                let id = glib::timeout_add_local(Duration::from_millis(120), move || {
                    progress.pulse();
                    glib::ControlFlow::Continue
                });
                pulse = Some(id);
            }
        } else if let Some(id) = pulse.take() {
            id.remove();
        }
        model.pulse.set(pulse);
    }
}

impl Drop for TaskContent {
    fn drop(&mut self) {
        if let Some(id) = self.pulse.get_mut().take() {
            id.remove();
        }
    }
}
