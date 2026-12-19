//! Shell：应用级共享服务。
//!
//! 它是**通用**的「跑任务 + 公共 UI」服务，不知道实例/游戏是什么：
//!
//! * [`Shell::run`] 把一张任务图跑起来，把进度事件转发给任务 popup，并返回一个
//!   **可 `await` 的结果句柄**（不是回调）；
//! * [`Shell::open_tasks`] 主动打开任务对话框；
//! * [`Shell::global_toast`] / [`Shell::page_toast`] 在主界面弹提示，前者始终显示，
//!   后者只在页面可见时显示。

use std::cell::Cell;

use std::sync::Arc;

use dmcl_account::requires_login;
use dmcl_task::{Cancelled, TaskGraph};

use super::tasks::{TaskMsg, TaskOutcome};
use super::toast::{PageToast, ToastService};

/// 任务失败原因：给用户看的文本，以及是否是需要重新登录的账户错误。
#[derive(Debug)]
pub(crate) struct TaskError {
    pub message: String,
    pub requires_login: bool,
}

/// 任务结果句柄：`finished().await` 拿到最终节点的 `Arc<O>`。
pub(crate) struct TaskHandle<O> {
    rx: tokio::sync::oneshot::Receiver<Result<Arc<O>, TaskError>>,
}

impl<O> TaskHandle<O> {
    pub async fn finished(self) -> Result<Arc<O>, String> {
        self.finished_detailed()
            .await
            .map_err(|error| error.message)
    }

    /// 和 `finished` 一样，但保留结构化失败原因，供启动链判断是否需要重新登录。
    pub async fn finished_detailed(self) -> Result<Arc<O>, TaskError> {
        self.rx.await.unwrap_or_else(|_| {
            Err(TaskError {
                message: "任务已结束".into(),
                requires_login: false,
            })
        })
    }
}

/// 应用级共享服务。
pub(crate) struct Shell {
    /// 任务 popup 的入口（主线程）。
    tasks: relm4::Sender<TaskMsg>,
    /// 应用级提示服务。
    toasts: ToastService,
    next_id: Cell<u64>,
}

impl Shell {
    pub fn new(tasks: relm4::Sender<TaskMsg>, toasts: ToastService) -> Self {
        Self {
            tasks,
            toasts,
            next_id: Cell::new(0),
        }
    }

    /// 跑一张任务图：事件喂给任务 popup，返回结果句柄。
    pub fn run<O>(&self, name: String, graph: TaskGraph<O>) -> TaskHandle<O>
    where
        O: Send + Sync + 'static,
    {
        let id = self.next_id.get();
        self.next_id.set(id + 1);

        let cancel = graph.cancel_handle();
        let _ = self.tasks.send(TaskMsg::Start { id, name, cancel });

        let (tx, rx) = tokio::sync::oneshot::channel();
        let events = self.tasks.clone();
        let done = self.tasks.clone();
        relm4::spawn(async move {
            let raw = graph
                .run(move |event| {
                    let _ = events.send(TaskMsg::Event { id, event });
                })
                .await;
            // 先认出「用户取消」，再转成字符串：取消不是失败，界面要显示「已取消」。
            let cancelled = raw.as_ref().err().is_some_and(|err| {
                err.chain()
                    .any(|cause| cause.downcast_ref::<Cancelled>().is_some())
            });
            let login_required = raw.as_ref().err().is_some_and(requires_login);
            let result = raw.map_err(|err| TaskError {
                message: format!("{err:#}"),
                requires_login: login_required,
            });
            let outcome = match &result {
                Ok(_) => TaskOutcome::Succeeded,
                Err(error) if cancelled => TaskOutcome::Cancelled(Some(error.message.clone())),
                Err(error) => TaskOutcome::Failed(error.message.clone()),
            };
            let _ = done.send(TaskMsg::Finished { id, outcome });
            let _ = tx.send(result);
        });

        TaskHandle { rx }
    }

    /// 主动打开任务对话框（任务按钮走的是同一条 `TaskMsg::Open`）。
    pub fn open_tasks(&self) {
        let _ = self.tasks.send(TaskMsg::Open);
    }

    /// 应用级提示：始终显示，不依赖页面是否可见。
    pub fn global_toast(&self, text: &str) {
        self.toasts.global_toast(text);
    }

    /// 页面级提示：页面当前可见时才显示，否则直接丢弃。
    pub fn page_toast(&self, page: &PageToast, text: &str) {
        self.toasts.page_toast(page, text);
    }
}
