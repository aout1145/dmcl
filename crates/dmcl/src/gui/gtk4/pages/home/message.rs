//! 主页的消息。

use std::path::PathBuf;
use std::sync::Arc;

use dmcl_launch::{GameSession, PreparedLaunch};

use crate::config::{LaunchConfig, LoadedInstanceConfig};
use crate::gui::gtk4::widgets::account_login::LoginMsg;
use crate::gui::gtk4::widgets::instance_icon::InstanceIcon;

/// 一个已安装实例及其分类与图标。
#[derive(Debug, Clone)]
pub(crate) struct InstanceEntry {
    pub(crate) name: String,
    pub(crate) category: Option<String>,
    pub(crate) icon: InstanceIcon,
}

/// 主页组件收到的消息。
#[derive(Debug)]
pub(crate) enum HomeMsg {
    /// 重新读取已安装的版本。
    Reload,
    /// 版本列表读取完成。
    Loaded(Result<Vec<InstanceEntry>, String>),
    /// 选中某个磁贴。
    Select(String),
    /// 取消选中。
    Deselect,
    /// 双击启动某个磁贴。
    Launch(String),
    /// 按下操作栏的启动 / 取消 / 停止按钮。
    Toggle,
    /// 实例配置读取完成（已备份并写回修复结果）；由主页统一处理弹窗或启动。
    InstanceConfigLoaded {
        name: String,
        token: u64,
        loaded: LoadedInstanceConfig,
    },
    /// 用户在实例配置警告框里点了「继续启动」。
    LaunchConfirmed {
        name: String,
        token: u64,
        launch: LaunchConfig,
    },
    /// 实例配置警告框被取消，或读取期间取消了这次启动。
    LaunchCancelled { name: String, token: u64 },
    /// 启动链成功拿到了游戏会话。
    Launched { name: String, session: GameSession },
    /// 启动链失败或被取消。
    LaunchFailed { name: String },
    /// 启动链因账户需要重新登录而中止；保留本次启动配置用于登录后重试。
    LaunchLoginRequired { name: String, launch: LaunchConfig },
    /// 启动触发的重新登录窗口事件。
    Login(LoginMsg),
    /// 重新登录的凭据已经写入钥匙串（或写入失败）。
    ReloginCredentialSaved {
        key: String,
        username: String,
        uuid: String,
        error: Option<String>,
    },
    /// 本页启动的进程已经退出。
    MonitorExited {
        name: String,
        stopped: bool,
        status: Result<std::process::ExitStatus, String>,
        launch: Arc<PreparedLaunch>,
        log_path: Option<PathBuf>,
    },
    /// 崩溃日志导出完成。
    ExportFinished(Result<PathBuf, String>),
    /// 版本目录监听失败。
    WatchFailed(String),
    /// 打开选中实例的「管理」页。
    Manage,
    /// 打开「新建实例」方式选择框。
    CreateInstance,
    /// 共享配置变了：句柄指向新值，只需重画。
    ConfigChanged,
}
