//! 主页实例运行状态的纯状态机。
//!
//! 每个活动实例只处于一个互斥状态；这里不依赖 GTK，方便直接单测状态转换与过期消息。

use std::collections::HashMap;
use std::sync::Arc;

use dmcl_task::CancelHandle;
use tokio::sync::Notify;

/// 实例的运行状态。界面文案、按钮动作、磁贴绿点都从它派生。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstanceState {
    /// 没在启动，也没在运行。
    Idle,
    /// 启动链还在跑，游戏进程尚未起来。
    Starting,
    /// 游戏进程已经起来。
    Running,
    /// 已经请求停止/取消，正在等启动链或游戏进程收尾。
    Stopping,
}

/// 活动实例的互斥阶段。Idle 不进入表。
#[derive(Debug)]
enum RuntimeEntry {
    /// 正在异步读取实例配置；尚未创建启动链。
    LoadingConfig { token: u64 },
    /// 本页启动链正在跑。
    Launching { token: u64, cancel: CancelHandle },
    /// 已请求取消启动链，正在等它收尾。
    Cancelling { token: u64 },
    /// 本页拿到的游戏进程正在监视。
    Running { stop: Arc<Notify> },
    /// 已请求停止，正在等进程退出。
    Stopping,
}

/// 停止请求需要执行的副作用。
pub(super) enum StopAction {
    /// 无需动作（没有活动实例或已经在停止中）。
    None,
    /// 读取配置阶段直接撤销占位，不留下活动实例。
    RemoveConfig,
    /// 取消正在跑的启动链。
    CancelLaunch(CancelHandle),
    /// 通知正在监视的游戏进程退出。
    StopProcess(Arc<Notify>),
}

/// 启动链因重新登录中止时的处理结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReloginTake {
    /// 提交过启动且尚未取消：移出活动表并允许重新登录后重试。
    Retry,
    /// 用户已取消这次启动：只移出活动表，不弹重新登录窗口。
    Cancelled,
    /// 过期或已不存在的启动结果，忽略。
    Ignore,
}

/// 启动成功后的监视参数。
pub(super) struct MonitorStart {
    pub(super) stop: Arc<Notify>,
    /// 启动期间用户已经点了停止：监视一开始就立即请求停止游戏。
    pub(super) stop_immediately: bool,
}

/// 当前活动实例表，按版本名索引。
#[derive(Default)]
pub(crate) struct RuntimeTable {
    entries: HashMap<String, RuntimeEntry>,
}

impl RuntimeTable {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// 占住配置读取阶段，防止重复点击并发启动。
    pub(super) fn start_config_load(&mut self, name: String, token: u64) {
        self.entries
            .insert(name, RuntimeEntry::LoadingConfig { token });
    }

    /// 仍在等待同一实例的同一次配置读取结果。
    pub(super) fn is_loading_config(&self, name: &str, token: u64) -> bool {
        matches!(
            self.entries.get(name),
            Some(RuntimeEntry::LoadingConfig { token: current }) if *current == token
        )
    }

    /// 配置读取完成后改记启动链阶段；过期结果返回 `false`。
    pub(super) fn begin_launch(&mut self, name: &str, token: u64, cancel: CancelHandle) -> bool {
        let Some(entry) = self.entries.get_mut(name) else {
            return false;
        };
        if matches!(entry, RuntimeEntry::LoadingConfig { token: current } if *current == token) {
            *entry = RuntimeEntry::Launching { token, cancel };
            true
        } else {
            false
        }
    }

    /// 撤销尚未开始的配置读取占位；token 不匹配时不动。
    pub(super) fn remove_loading_config(&mut self, name: &str, token: u64) -> bool {
        if self.is_loading_config(name, token) {
            self.entries.remove(name);
            true
        } else {
            false
        }
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// 已安装版本之外、但仍需显示的幽灵实例名。
    pub(super) fn active_names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    pub(super) fn state_of(&self, name: &str) -> InstanceState {
        match self.entries.get(name) {
            None => InstanceState::Idle,
            Some(RuntimeEntry::LoadingConfig { .. } | RuntimeEntry::Launching { .. }) => {
                InstanceState::Starting
            }
            Some(RuntimeEntry::Cancelling { .. } | RuntimeEntry::Stopping) => {
                InstanceState::Stopping
            }
            Some(RuntimeEntry::Running { .. }) => InstanceState::Running,
        }
    }

    /// 用户请求停止 / 取消，转换状态并返回要执行的副作用。
    pub(super) fn stop(&mut self, name: &str) -> StopAction {
        let Some(entry) = self.entries.get_mut(name) else {
            return StopAction::None;
        };
        match entry {
            RuntimeEntry::LoadingConfig { .. } => {
                self.entries.remove(name);
                StopAction::RemoveConfig
            }
            RuntimeEntry::Launching { token, cancel } => {
                let cancel = cancel.clone();
                let token = *token;
                *entry = RuntimeEntry::Cancelling { token };
                StopAction::CancelLaunch(cancel)
            }
            RuntimeEntry::Cancelling { .. } | RuntimeEntry::Stopping => StopAction::None,
            RuntimeEntry::Running { stop } => {
                let stop = Arc::clone(stop);
                *entry = RuntimeEntry::Stopping;
                StopAction::StopProcess(stop)
            }
        }
    }

    /// 启动链返回游戏会话；只接受同一 token 的启动。
    pub(super) fn on_launched(&mut self, name: &str, token: u64) -> Option<MonitorStart> {
        let entry = self.entries.get_mut(name)?;
        match entry {
            RuntimeEntry::Launching { token: current, .. } if *current == token => {
                let stop = Arc::new(Notify::new());
                *entry = RuntimeEntry::Running {
                    stop: Arc::clone(&stop),
                };
                Some(MonitorStart {
                    stop,
                    stop_immediately: false,
                })
            }
            RuntimeEntry::Cancelling { token: current } if *current == token => {
                let stop = Arc::new(Notify::new());
                *entry = RuntimeEntry::Stopping;
                Some(MonitorStart {
                    stop,
                    stop_immediately: true,
                })
            }
            _ => None,
        }
    }

    /// 启动链失败或被取消；只移除同一 token 的启动状态。
    pub(super) fn on_launch_failed(&mut self, name: &str, token: u64) -> bool {
        let matches = matches!(
            self.entries.get(name),
            Some(
                RuntimeEntry::Launching { token: current, .. }
                    | RuntimeEntry::Cancelling { token: current }
            ) if *current == token
        );
        if matches {
            self.entries.remove(name);
        }
        matches
    }

    /// 启动链因账户需要重新登录中止；移出活动表并区分是否仍应重试。
    pub(super) fn take_for_relogin(&mut self, name: &str, token: u64) -> ReloginTake {
        match self.entries.get(name) {
            Some(RuntimeEntry::Launching { token: current, .. }) if *current == token => {
                self.entries.remove(name);
                ReloginTake::Retry
            }
            Some(RuntimeEntry::Cancelling { token: current }) if *current == token => {
                self.entries.remove(name);
                ReloginTake::Cancelled
            }
            _ => ReloginTake::Ignore,
        }
    }

    /// 本页监视的游戏退出；只接受 Running / Stopping 阶段的结果。
    pub(super) fn on_monitor_exited(&mut self, name: &str) -> bool {
        let matches = matches!(
            self.entries.get(name),
            Some(RuntimeEntry::Running { .. } | RuntimeEntry::Stopping)
        );
        if matches {
            self.entries.remove(name);
        }
        matches
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(table: &mut RuntimeTable, name: &str, token: u64) -> CancelHandle {
        table.start_config_load(name.to_string(), token);
        let cancel = CancelHandle::default();
        assert!(table.begin_launch(name, token, cancel.clone()));
        cancel
    }

    #[test]
    fn launch_transitions_and_stale_tokens_are_ignored() {
        let mut table = RuntimeTable::new();
        table.start_config_load("a".to_string(), 1);
        assert_eq!(table.state_of("a"), InstanceState::Starting);
        assert!(table.is_loading_config("a", 1));
        assert!(!table.is_loading_config("a", 2));

        let cancel = CancelHandle::default();
        assert!(!table.begin_launch("a", 2, cancel.clone()));
        assert!(table.begin_launch("a", 1, cancel));
        assert!(!table.begin_launch("a", 1, CancelHandle::default()));
        assert_eq!(table.state_of("a"), InstanceState::Starting);

        assert!(table.on_launched("a", 2).is_none());
        let start = table.on_launched("a", 1).expect("应开始监视");
        assert!(!start.stop_immediately);
        assert_eq!(table.state_of("a"), InstanceState::Running);
        assert!(table.on_monitor_exited("a"));
        assert!(!table.on_monitor_exited("a"));
        assert_eq!(table.state_of("a"), InstanceState::Idle);
    }

    #[test]
    fn cancelling_during_config_load_removes_the_placeholder() {
        let mut table = RuntimeTable::new();
        table.start_config_load("a".to_string(), 1);
        assert!(matches!(table.stop("a"), StopAction::RemoveConfig));
        assert_eq!(table.state_of("a"), InstanceState::Idle);
        assert!(!table.is_loading_config("a", 1));
        assert!(!table.remove_loading_config("a", 1));
    }

    #[test]
    fn cancelling_a_launch_keeps_it_stopping_and_stops_a_late_session() {
        let mut table = RuntimeTable::new();
        let cancel = launch(&mut table, "a", 1);
        let StopAction::CancelLaunch(handle) = table.stop("a") else {
            panic!("应取消启动链");
        };
        handle.cancel();
        assert!(cancel.is_cancelled());
        assert_eq!(table.state_of("a"), InstanceState::Stopping);
        assert!(matches!(table.stop("a"), StopAction::None));

        // 过期 token 不能改动状态；同一 token 返回的会话要立即停止。
        assert!(!table.on_launch_failed("a", 2));
        let start = table.on_launched("a", 1).expect("仍应接收取消期间的会话");
        assert!(start.stop_immediately);
        assert_eq!(table.state_of("a"), InstanceState::Stopping);
        assert!(table.on_monitor_exited("a"));
        assert!(!table.contains("a"));
    }

    #[test]
    fn launch_failure_only_removes_matching_token() {
        let mut table = RuntimeTable::new();
        table.start_config_load("a".to_string(), 1);
        assert!(!table.on_launch_failed("a", 1));
        assert!(table.is_loading_config("a", 1));

        launch(&mut table, "b", 2);
        assert!(!table.on_launch_failed("b", 3));
        assert!(table.on_launch_failed("b", 2));
        assert!(!table.contains("b"));
    }

    #[tokio::test]
    async fn stopping_a_running_process_notifies_once() {
        let mut table = RuntimeTable::new();
        launch(&mut table, "a", 1);
        let _start = table.on_launched("a", 1).unwrap();
        let StopAction::StopProcess(stop) = table.stop("a") else {
            panic!("应停止进程");
        };
        assert_eq!(table.state_of("a"), InstanceState::Stopping);
        assert!(matches!(table.stop("a"), StopAction::None));

        // Notify 会保存一次许可，即使监视任务还没开始等也能收到停止。
        stop.notify_one();
        let notified = stop.notified();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), notified)
                .await
                .is_ok()
        );
        assert!(table.on_monitor_exited("a"));
    }

    #[test]
    fn relogin_take_distinguishes_cancelled_launch() {
        let mut table = RuntimeTable::new();
        launch(&mut table, "a", 1);
        assert_eq!(table.take_for_relogin("a", 2), ReloginTake::Ignore);
        assert_eq!(table.take_for_relogin("a", 1), ReloginTake::Retry);
        assert!(!table.contains("a"));

        launch(&mut table, "b", 3);
        assert!(matches!(table.stop("b"), StopAction::CancelLaunch(_)));
        assert_eq!(table.take_for_relogin("b", 3), ReloginTake::Cancelled);
        assert!(!table.contains("b"));
    }
}
