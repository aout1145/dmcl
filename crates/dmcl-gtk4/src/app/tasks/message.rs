//! 任务中心（完整任务对话框与单任务状态对话框）的消息。

use dmcl_task::{CancelHandle, TaskEvent};
use relm4::prelude::DynamicIndex;

use super::single::SingleTaskDialogOut;
use super::task_view::TaskOutcome;

/// 任务开始时的展示方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskStartDisplay {
    /// 只进入完整任务列表。
    ListOnly,
    /// 同时弹出只显示这个任务的单任务状态对话框。
    SingleDialog,
}

/// 任务对话框收到的消息。
#[derive(Debug)]
pub(crate) enum TaskMsg {
    /// 打开对话框。
    Open,
    /// 一个任务开始。
    Start {
        id: u64,
        name: String,
        cancel: CancelHandle,
        display: TaskStartDisplay,
    },
    /// 任务事件流里的一条。
    Event { id: u64, event: TaskEvent },
    /// 任务结束。
    Finished { id: u64, outcome: TaskOutcome },
    /// 卡片右上角的叉：运行中 = 取消，已结束 = 清除这条记录。
    CloseCard(DynamicIndex),
    /// 单任务状态对话框的输出。
    SingleDialog(SingleTaskDialogOut),
    /// 用户关闭了任务对话框（Esc / 标题栏关闭按钮）：只收起，不取消任务。
    Closed,
    /// 用户请求关闭主窗口：有未结束任务时先确认。
    CloseMain,
    /// 确认退出：取消所有未结束的任务，等它们连同回滚全部结束后再通知 app 层退出。
    CancelAllAndQuit,
}
