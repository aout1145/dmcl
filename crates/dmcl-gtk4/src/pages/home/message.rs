//! 主页的消息、输出与后台命令结果。

use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::Arc;

use dmcl_launch::{GameSession, PreparedLaunch};

use crate::widgets::account_login::LoginMsg;
use crate::widgets::instance_icon::InstanceIcon;
use dmcl_config::{LaunchConfig, LoadedInstanceConfig};

/// 一个已安装实例及其分类与图标。
#[derive(Debug, Clone)]
pub(crate) struct InstanceEntry {
    pub(crate) name: String,
    pub(crate) category: Option<String>,
    pub(crate) icon: InstanceIcon,
}

/// 主页发给 App 的动作。App 用创建主页时捕获的 root 处理，不需要跟踪当前选中的主页。
#[derive(Debug)]
pub(crate) enum HomeOut {
    /// 打开「新建实例」页；`categories` 是当前主页已有分类的拷贝，用于输入建议。
    CreateCustom { categories: Vec<String> },
    /// 打开在线整合包浏览页；`categories` 是当前主页已有分类的拷贝，用于输入建议。
    BrowseModpacks { categories: Vec<String> },
    /// 打开某个实例的设置页；`categories` 是当前主页已有分类的拷贝，用于分类输入建议。
    Manage {
        name: String,
        categories: Vec<String>,
    },
}

/// 主页组件收到的消息。
#[derive(Debug)]
pub(crate) enum HomeMsg {
    /// 初始化完成：开始监听版本目录并首次扫描。
    Started,
    /// 重新读取已安装的版本（例如重新打开标签页）。
    Reload,
    /// 选中某个磁贴。
    Select(String),
    /// 取消选中。
    Deselect,
    /// 双击启动某个磁贴。
    Launch(String),
    /// 按下操作栏的启动 / 取消 / 停止按钮。
    Toggle,
    /// 打开选中实例的「管理」页。
    Manage,
    /// 打开「新建实例」方式选择框。
    CreateInstance,
    /// 创建实例对话框选择了「自定义」。
    CreateCustom,
    /// 创建实例对话框选择了「导入」：打开文件向导。
    ImportModpack,
    /// 创建实例对话框选择了「整合包」。
    BrowseModpacks,
    /// 文件向导选好了整合包文件。
    ModpackPicked(PathBuf),
    /// 导入整合包对话框关闭或已提交安装。
    ModpackDialogClosed,
    /// 创建实例对话框关闭了。
    CreateDialogClosed,
    /// 用户在实例配置警告框里点了「继续启动」。
    LaunchConfirmed {
        name: String,
        token: u64,
        launch: LaunchConfig,
    },
    /// 实例配置警告框被取消，或读取期间取消了这次启动。
    LaunchCancelled { name: String, token: u64 },
    /// 实例配置警告框关闭了。
    WarningDialogClosed,
    /// 崩溃日志导出完成。
    CrashExportFinished(Result<PathBuf, String>),
    /// 崩溃日志对话框关闭了。
    CrashDialogClosed,
    /// 启动触发的重新登录窗口事件。
    Login(LoginMsg),
}

/// 主页后台任务发回的结果。
#[derive(Debug)]
pub(crate) enum HomeCmd {
    /// 版本列表扫描完成。
    Loaded {
        generation: u64,
        result: Result<Vec<InstanceEntry>, String>,
    },
    /// 版本目录出现相关变更。
    VersionsChanged,
    /// 版本目录监听失败。
    WatchFailed(String),
    /// 实例配置读取完成（已备份并写回修复结果）。
    ConfigLoaded {
        name: String,
        token: u64,
        loaded: LoadedInstanceConfig,
    },
    /// 启动链结束。
    LaunchFinished {
        name: String,
        token: u64,
        outcome: LaunchOutcome,
    },
    /// 本页启动的进程已经退出。
    MonitorExited {
        name: String,
        stopped: bool,
        status: Result<ExitStatus, String>,
        launch: Arc<PreparedLaunch>,
        log_path: Option<PathBuf>,
    },
    /// 重新登录的凭据已经写入钥匙串（或写入失败）。
    ReloginCredentialSaved {
        generation: u64,
        key: String,
        username: String,
        uuid: String,
        error: Option<String>,
    },
}

/// 启动链最终结果。
#[derive(Debug)]
pub(crate) enum LaunchOutcome {
    /// 成功拿到游戏会话。
    Launched(GameSession),
    /// 启动链失败或被取消。
    Failed,
    /// 启动链因账户需要重新登录而中止；保留本次启动配置用于登录后重试。
    LoginRequired(LaunchConfig),
}
