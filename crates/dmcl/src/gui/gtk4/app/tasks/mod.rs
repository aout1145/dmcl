//! 任务中心：完整任务列表对话框、单任务状态对话框、任务卡片、取消、警告确认与起止提示。
//!
//! 任务相关的一切都在这里；它不知道任务是什么，事件由
//! [`crate::gui::gtk4::app::Shell`] 转发过来。

mod confirm;
pub(crate) mod message;
mod single;
mod step_row;
mod task_card;
mod task_content;
mod task_row;
mod task_view;

use std::collections::HashMap;

use crate::gui::gtk4::set_dialog_content_margins;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_task::{CancelHandle, TaskEvent};

pub(crate) use message::{TaskMsg, TaskStartDisplay};
/// 任务内容区的全局样式（日志区边框）。
pub(crate) use task_content::CSS;
/// 任务图的最终结果。
pub(crate) use task_view::TaskOutcome;

use super::{ToastService, main_window};
use single::{SingleTaskDialog, SingleTaskDialogInit, SingleTaskDialogMsg, SingleTaskDialogOut};
use task_card::{CardOut, TaskCard, TaskCardInit};

/// 任务对话框发给 root 的消息。
#[derive(Debug)]
pub(crate) enum TaskCenterOut {
    /// 当前运行中（含取消中）的任务数，用来更新标题栏角标。
    RunningCount(usize),
    /// 可以退出主窗口了（没有任务，或确认取消的任务及其回滚已全部结束）。
    Quit,
}

pub(crate) struct TaskCenter {
    /// 组件本身就是那个模态对话框。
    dialog: adw::Dialog,
    /// 任务卡片列表；空列表时 `GtkStack` 切到空状态。
    cards: FactoryVecDeque<TaskCard>,
    cancels: HashMap<u64, CancelHandle>,
    /// 弹起止提示用。
    toasts: ToastService,
    /// 当前的单任务状态对话框；同一时间只保留一个，后来的弹窗请求直接忽略。
    single_dialog: Option<SingleDialog>,
    /// 上次上报给标题栏的未结束任务数，只在变化时发消息。
    reported_running: usize,
    /// 退出流程阶段；确认退出后等待所有任务（含回滚）结束。
    quit: QuitPhase,
}

/// 单任务状态对话框及其对应的任务 id。
struct SingleDialog {
    task_id: u64,
    controller: Controller<SingleTaskDialog>,
}

/// 关闭主窗口的退出流程阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuitPhase {
    Idle,
    /// 已确认取消任务退出：等所有任务（含回滚）结束后再通知 app 层退出。
    Canceling,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for TaskCenter {
    type Init = ToastService;
    type Input = TaskMsg;
    type Output = TaskCenterOut;

    view! {
        adw::Dialog {
            set_title: "任务",
            // 对话框不能拖动改尺寸，用固定的内容尺寸；主窗口更小时会自动缩小。
            set_content_width: 640,
            set_content_height: 720,

            // 关闭（Esc / 标题栏关闭按钮）只收起对话框，不取消任务；内容保留，下次打开沿用。
            connect_closed[sender] => move |_| {
                sender.input(TaskMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Stack {
                    add_named[Some("list")] = &gtk::ScrolledWindow {
                        set_vexpand: true,

                        #[local_ref]
                        cards_box -> gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 6,
                        },
                    },

                    add_named[Some("empty")] = &adw::StatusPage {
                        set_icon_name: Some("view-list-symbolic"),
                        set_title: "暂无任务",
                        set_description: Some("启动或安装时，任务会出现在这里"),
                    },

                    #[watch]
                    set_visible_child_name: if model.cards.is_empty() { "empty" } else { "list" },
                },
            },
        }
    }

    fn init(
        toasts: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let cards = FactoryVecDeque::builder()
            .launch(gtk::Box::new(gtk::Orientation::Vertical, 6))
            .forward(sender.input_sender(), |out| match out {
                CardOut::Close(index) => TaskMsg::CloseCard(index),
            });

        let model = TaskCenter {
            dialog: root.clone(),
            cards,
            cancels: HashMap::new(),
            toasts,
            single_dialog: None,
            reported_running: 0,
            quit: QuitPhase::Idle,
        };

        let cards_box = model.cards.widget();
        set_dialog_content_margins(cards_box);
        let widgets = view_output!();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            TaskMsg::Open => {
                if let Some(window) = main_window() {
                    self.dialog.present(Some(&window));
                }
            }
            TaskMsg::Start {
                id,
                name,
                cancel,
                display,
            } => {
                self.cards.guard().push_front(TaskCardInit {
                    id,
                    name: name.clone(),
                });
                self.cancels.insert(id, cancel);
                if display == TaskStartDisplay::SingleDialog {
                    self.open_single_dialog(id, name.clone(), &sender);
                }
                self.toasts.global_toast(&format!("任务「{name}」开始"));
            }
            TaskMsg::Event { id, event } => {
                // 需要用户拍板的警告：弹模态确认框（任务在 gate 上等着）。
                if let TaskEvent::Warning {
                    message, decision, ..
                } = &event
                {
                    // 确认框和任务对话框都 present 在主窗口里，后 present 的显示在上层；
                    // 所以不用把任务列表强行弹出来，也不必关心任务对话框是否开着。
                    // 确认框的标题用任务名（没有的话退回「确认」）。
                    let title = self
                        .cards
                        .iter()
                        .find(|card| card.id == id)
                        .map(|card| card.name().to_string())
                        .unwrap_or_else(|| "确认".to_string());
                    if let Some(window) = main_window() {
                        confirm::ask(&window, &title, message, decision.clone());
                    }
                }
                let index = self.cards.iter().position(|card| card.id == id);
                if let Some(index) = index {
                    let mut guard = self.cards.guard();
                    if let Some(card) = guard.get_mut(index) {
                        card.apply(&event);
                    }
                }
                if let Some(dialog) = &self.single_dialog
                    && dialog.task_id == id
                {
                    let _ = dialog
                        .controller
                        .sender()
                        .send(SingleTaskDialogMsg::Event(event));
                }
            }
            TaskMsg::Finished { id, outcome } => {
                let index = self.cards.iter().position(|card| card.id == id);
                let name = index
                    .and_then(|index| self.cards.get(index))
                    .map(|card| card.name().to_string())
                    .unwrap_or_default();
                let text = match &outcome {
                    TaskOutcome::Succeeded => format!("任务「{name}」完成"),
                    TaskOutcome::Cancelled(_) => format!("任务「{name}」已取消"),
                    TaskOutcome::Failed(_) => format!("任务「{name}」失败"),
                };

                if let Some(dialog) = &self.single_dialog
                    && dialog.task_id == id
                {
                    let _ = dialog
                        .controller
                        .sender()
                        .send(SingleTaskDialogMsg::Finished(outcome.clone()));
                }
                if let Some(index) = index {
                    let mut guard = self.cards.guard();
                    if let Some(card) = guard.get_mut(index) {
                        card.finish(outcome);
                    }
                }
                self.cancels.remove(&id);
                self.toasts.global_toast(&text);
                self.finish_quit_if_ready(&sender);
            }
            TaskMsg::CloseCard(index) => {
                let index = index.current_index();
                if let Some(card) = self.cards.get(index) {
                    let id = card.id;

                    if card.is_finished() {
                        // 已结束：清除这条记录。
                        self.cards.guard().remove(index);
                        self.cancels.remove(&id);
                    } else {
                        self.cancel_task(id);
                    }
                }
            }
            TaskMsg::SingleDialog(out) => match out {
                SingleTaskDialogOut::Closed { id } => {
                    if self
                        .single_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.task_id == id)
                    {
                        self.single_dialog = None;
                    }
                }
                SingleTaskDialogOut::Cancel { id } => self.cancel_task(id),
            },
            TaskMsg::Closed => self.clear_succeeded(),
            TaskMsg::CloseMain => {
                if self.quit != QuitPhase::Idle {
                    return;
                }
                if self.cards.iter().any(|card| !card.is_finished()) {
                    self.confirm_quit(&sender);
                } else {
                    let _ = sender.output(TaskCenterOut::Quit);
                }
            }
            TaskMsg::CancelAllAndQuit => {
                if self.quit != QuitPhase::Idle {
                    return;
                }
                self.quit = QuitPhase::Canceling;
                self.cancel_unfinished();
                self.finish_quit_if_ready(&sender);
            }
        }

        let running = self.cards.iter().filter(|card| !card.is_finished()).count();
        if running != self.reported_running {
            self.reported_running = running;
            let _ = sender.output(TaskCenterOut::RunningCount(running));
        }
    }
}

impl TaskCenter {
    /// 为指定任务打开单任务状态对话框；已有对话框时忽略请求。
    fn open_single_dialog(&mut self, task_id: u64, name: String, sender: &ComponentSender<Self>) {
        if self.single_dialog.is_some() {
            return;
        }
        let controller = SingleTaskDialog::builder()
            .launch(SingleTaskDialogInit { id: task_id, name })
            .forward(sender.input_sender(), TaskMsg::SingleDialog);
        self.single_dialog = Some(SingleDialog {
            task_id,
            controller,
        });
    }

    /// 请求取消一个任务，同时同步完整列表里的卡片和对应的单任务对话框。
    fn cancel_task(&mut self, id: u64) {
        if let Some(cancel) = self.cancels.get(&id) {
            cancel.cancel();
        }
        let index = self.cards.iter().position(|card| card.id == id);
        if let Some(index) = index {
            let mut guard = self.cards.guard();
            if let Some(card) = guard.get_mut(index) {
                card.request_cancel();
            }
        }
        if let Some(dialog) = &self.single_dialog
            && dialog.task_id == id
        {
            let _ = dialog
                .controller
                .sender()
                .send(SingleTaskDialogMsg::CancelRequested);
        }
    }

    /// 所有任务都结束后才允许销毁窗口，否则进程退出会打断仍在执行的回滚。
    fn finish_quit_if_ready(&self, sender: &ComponentSender<Self>) {
        if self.quit == QuitPhase::Canceling && self.cards.iter().all(TaskCard::is_finished) {
            let _ = sender.output(TaskCenterOut::Quit);
        }
    }

    /// 关闭主窗口时还有任务在跑：确认后取消任务并退出。
    fn confirm_quit(&self, sender: &ComponentSender<Self>) {
        let dialog = adw::AlertDialog::new(
            Some("任务仍在运行"),
            Some("关闭主窗口会取消正在运行的任务。确定退出吗？"),
        );
        dialog.add_response("cancel", "取消");
        dialog.add_response("quit", "取消任务并退出");
        dialog.set_response_appearance("quit", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");

        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |_, response| {
            if response == "quit" {
                let _ = input.send(TaskMsg::CancelAllAndQuit);
            }
        });

        // 与任务对话框共用主窗口的对话框宿主，present 后显示在它上层。
        if let Some(window) = main_window() {
            dialog.present(Some(&window));
        }
    }

    /// 给所有还没结束的卡片发取消请求；已经结束的不动。
    fn cancel_unfinished(&mut self) {
        let unfinished: Vec<u64> = self
            .cards
            .iter()
            .filter(|card| !card.is_finished())
            .map(|card| card.id)
            .collect();

        for id in unfinished {
            self.cancel_task(id);
        }
    }

    /// 去掉所有成功的卡片（收起对话框时用），失败、已取消和运行中的保留。
    fn clear_succeeded(&mut self) {
        let mut removed = Vec::new();
        {
            let mut guard = self.cards.guard();
            for index in (0..guard.len()).rev() {
                if guard.get(index).is_some_and(TaskCard::is_succeeded)
                    && let Some(card) = guard.remove(index)
                {
                    removed.push(card.id);
                }
            }
        }
        for id in removed {
            self.cancels.remove(&id);
        }
    }
}
