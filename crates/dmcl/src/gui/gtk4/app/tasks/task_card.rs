//! 单个任务卡片（工厂组件）：任务名、进度（运行中）或结果（已完成 / 失败）、可展开的
//! 步骤明细与日志。
//!
//! 卡片的状态全在 [`TaskCard`] 里，视图用 `view!` 声明、`#[watch]` 刷新；父组件直接改模型
//! 并让工厂重新渲染。日志用 `GtkTextView` 只追加新行，展开时滚到最后一行；不确定进度条
//! 需要定时 `pulse()`，这两项 `view!` 表达不了，放在 `post_view` 里做最小同步。

use std::cell::Cell;
use std::time::Duration;

use relm4::adw;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use dmcl_task::TaskEvent;

use super::step_row::{StepRow, StepRowMsg};
use super::task_view::{StepView, TaskOutcome, TaskState, TaskStatus};

/// 任务卡片日志区的样式（全局 CSS）：边框 + 比正文更小的日志字体。
pub(crate) const CSS: &str = "\
.dmcl-task-log { border: 1px solid color-mix(in srgb, currentColor 18%, transparent); border-radius: 6px; }
.dmcl-task-log-text { font-size: 0.8em; }
.dmcl-step-header { font-weight: normal; }
.dmcl-step-title { font-size: 0.88em; font-weight: normal; }";

/// 卡片发给任务对话框的消息。
#[derive(Debug)]
pub(crate) enum CardOut {
    /// 点右上角的叉（运行中 = 取消，已结束 = 清除）。
    Close(DynamicIndex),
}

/// 卡片自己的消息（只来自界面）。`logs_rendered` / `scroll_request` / `pulse` 是
/// `post_view` 的视图同步游标与定时器句柄，不是业务状态。
#[derive(Debug)]
pub(crate) enum CardMsg {
    /// 日志区的展开状态变了。
    LogsToggled(bool),
}

/// 一次性的滚动请求；由 `update` 记下、`post_view` 消费。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ScrollRequest {
    #[default]
    Idle,
    Pending,
}

pub(crate) struct TaskCard {
    /// 任务 id（任务对话框按它分发事件）。
    pub(crate) id: u64,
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

#[relm4::factory(pub(crate))]
impl FactoryComponent for TaskCard {
    type Init = (u64, String);
    type Input = CardMsg;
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
                            set_label: &self.state.name,
                        },
                    },

                    #[local_ref]
                    steps_box_widget -> gtk::Box {},

                    gtk::Label {
                        set_xalign: 0.0,
                        set_wrap: true,
                        set_wrap_mode: gtk::pango::WrapMode::WordChar,
                        set_selectable: true,
                        add_css_class: "caption",
                        #[watch]
                        set_label: self.reason_text(),
                        #[watch]
                        set_visible: self.reason_visible(),
                        #[watch]
                        set_css_classes: &self.reason_classes(),
                    },

                    gtk::Separator {
                        set_margin_top: 4,
                        set_margin_bottom: 4,
                        #[watch]
                        set_visible: self.progress_visible(),
                    },

                    #[name(progress)]
                    gtk::ProgressBar {
                        set_show_text: false,
                        set_hexpand: true,
                        set_margin_bottom: 4,
                        #[watch]
                        set_visible: self.progress_visible(),
                        #[track = "self.state.global_fraction().is_some()"]
                        set_fraction: self.state.global_fraction().unwrap_or(0.0),
                    },

                    gtk::Expander {
                        set_tooltip_text: Some("日志"),
                        connect_expanded_notify[sender] => move |expander| {
                            sender.input(CardMsg::LogsToggled(expander.is_expanded()));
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
                                set_label: &self.state.progress_text(),
                                #[watch]
                                set_visible: self.progress_info_visible(),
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
                    set_sensitive: self.state.status != TaskStatus::Canceling,
                    connect_clicked[sender, index] => move |_| {
                        let _ = sender.output(CardOut::Close(index.clone()));
                    },
                },
            },
        }
    }

    fn init_model(
        (id, name): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        let steps_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        steps_box.set_margin_top(6);
        let steps: FactoryVecDeque<StepRow> = FactoryVecDeque::builder().launch(steps_box).detach();
        Self {
            id,
            state: TaskState::new(name),
            logs_rendered: Cell::new(0),
            scroll_request: Cell::new(ScrollRequest::Idle),
            pulse: Cell::new(None),
            steps,
            step_snapshot: Vec::new(),
        }
    }

    fn init_widgets(
        &mut self,
        index: &DynamicIndex,
        root: Self::Root,
        _returned_widget: &<Self::ParentWidget as relm4::factory::FactoryView>::ReturnedWidget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let steps_box_widget = self.steps.widget().clone();
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            CardMsg::LogsToggled(expanded) => {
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
        let rendered = self.logs_rendered.get();
        if rendered < self.state.logs.len() {
            if rendered == 0 {
                buffer.set_text(&self.state.logs_text());
            } else {
                let appended = self.state.logs[rendered..].join("\n");
                let mut end = buffer.end_iter();
                buffer.insert(&mut end, "\n");
                buffer.insert(&mut end, &appended);
            }
            self.logs_rendered.set(self.state.logs.len());
        }

        // 展开时等布局完成再滚到最后一行。
        if self.scroll_request.replace(ScrollRequest::Idle) == ScrollRequest::Pending {
            let adjustment = widgets.log_scroll.vadjustment();
            glib::idle_add_local_once(move || {
                adjustment.set_value(
                    (adjustment.upper() - adjustment.page_size()).max(adjustment.lower()),
                );
            });
        }

        // 只有「运行中 + 仍有任务 + 没有确定进度」才需要 pulse 定时器。
        let mut pulse = self.pulse.take();
        if self.state.wants_pulse() {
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
        self.pulse.set(pulse);
    }
}

impl TaskCard {
    /// 应用一条事件。
    pub fn apply(&mut self, event: &TaskEvent) {
        self.state.apply(event);
        self.sync_steps();
    }

    /// 任务结束。
    pub fn finish(&mut self, outcome: TaskOutcome) {
        self.state.finish(outcome);
        self.sync_steps();
    }

    /// 请求取消（运行中才生效）。
    pub fn request_cancel(&mut self) {
        self.state.request_cancel();
        self.sync_steps();
    }

    /// 任务名。
    pub fn name(&self) -> &str {
        &self.state.name
    }

    /// 是否已经结束（成功、失败或被取消）。
    pub fn is_finished(&self) -> bool {
        self.state.is_finished()
    }

    /// 是否成功完成。
    pub fn is_succeeded(&self) -> bool {
        self.state.status == TaskStatus::Done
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

    fn spinner_visible(&self) -> bool {
        matches!(
            self.state.status,
            TaskStatus::Running | TaskStatus::Canceling
        )
    }

    fn status_icon_visible(&self) -> bool {
        self.state.is_finished()
    }

    fn status_icon(&self) -> &'static str {
        match self.state.status {
            TaskStatus::Done => "object-select-symbolic",
            TaskStatus::Cancelled => "process-stop-symbolic",
            TaskStatus::Failed => "dialog-error-symbolic",
            TaskStatus::Running | TaskStatus::Canceling => "object-select-symbolic",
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

    fn close_icon(&self) -> &'static str {
        if self.state.is_finished() {
            "window-close-symbolic"
        } else {
            "process-stop-symbolic"
        }
    }

    fn close_tooltip(&self) -> &'static str {
        match self.state.status {
            TaskStatus::Running => "取消任务",
            TaskStatus::Canceling => "正在取消…",
            TaskStatus::Done | TaskStatus::Cancelled | TaskStatus::Failed => "清除这条记录",
        }
    }
}

impl Drop for TaskCard {
    fn drop(&mut self) {
        if let Some(id) = self.pulse.get_mut().take() {
            id.remove();
        }
    }
}
