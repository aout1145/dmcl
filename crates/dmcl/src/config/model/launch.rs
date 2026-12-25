//! `launch.*` 段、实例覆盖层，以及启动相关模型。

use serde::{Deserialize, Deserializer, Serialize};

use crate::config::model::java::JavaChoice;

/// 快速游玩的目标类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickPlayTarget {
    /// 单人世界的文件夹名。
    Singleplayer,
    /// 多人服务器地址。
    Multiplayer,
    /// Realms ID。
    Realms,
}

/// 启动后直接进入的世界 / 服务器。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuickPlayConfig {
    pub target: QuickPlayTarget,
    pub value: String,
}

/// 游戏进程的优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessPriority {
    /// 低于正常优先级。
    Low,
    /// 正常优先级。
    #[default]
    Normal,
    /// 高于正常优先级。
    High,
}

/// 启动时对所选 Java 的兼容性检查。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JvmCompatibility {
    /// 不检查 Java 版本与架构，直接使用选中的 Java。
    Ignore,
    /// 按用户的 Java 选择检查版本与架构；不匹配时等用户确认。
    Check,
    /// 自动选择 Java 时，没有合适的 Java 就下载；手动指定时同 [`Self::Check`]。
    #[default]
    Complete,
}

/// 启动时对游戏文件完整性的处理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameIntegrity {
    /// 不检查，也不补全缺失的文件。
    Ignore,
    /// 检查文件；不完整时等用户确认后继续，不补全。
    Check,
    /// 检查并补全缺失或损坏的文件。
    #[default]
    Complete,
}

/// 全局 `launch.*` 段，也是实例覆盖后的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LaunchConfig {
    /// 用哪一个 Java，或自动选择。
    pub java: JavaChoice,
    /// `accounts` 里的账户 uuid；`null` 表示没有选择账户。
    pub account: Option<String>,
    /// 是否为每个版本使用独立的游戏目录（`versions/<版本名>`）；关闭后共用根目录。
    pub version_isolation: bool,
    /// 是否全屏启动；关闭时使用下面的窗口宽高。
    pub fullscreen: bool,
    /// 窗口化时的初始尺寸（像素）—— 不可能为负。
    pub window_width: u32,
    pub window_height: u32,
    /// 启动后直接进入的单人世界、服务器或 Realm；`None` 表示进入主菜单。
    pub quick_play: Option<QuickPlayConfig>,
    /// 游戏进程的优先级。
    pub process_priority: ProcessPriority,
    /// 启动游戏时优先使用独立显卡；默认开启。Linux 注入 PRIME 环境变量，Windows 写入
    /// 高性能 GPU 注册表偏好。
    pub prefer_discrete_gpu: bool,
    /// 堆大小（MiB）；`None` 表示自动分配。
    pub min_memory: Option<u32>,
    pub max_memory: Option<u32>,
    /// 传给 `--versionType` 的文本，显示在游戏主菜单；空串表示使用版本 JSON 的 `type`。
    pub custom_info: String,
    /// 附加 JVM 参数；`None` 表示使用默认参数，`Some("")` 表示自定义但未填写。
    pub additional_jvm: Option<String>,
    /// 启动时对所选 Java 的兼容性检查。
    pub jvm_compatibility: JvmCompatibility,
    /// 启动时对游戏文件完整性的处理方式。
    pub game_integrity: GameIntegrity,
    pub additional_game: String,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            java: JavaChoice::Auto,
            account: None,
            version_isolation: true,
            fullscreen: false,
            window_width: 854,
            window_height: 480,
            quick_play: None,
            process_priority: ProcessPriority::Normal,
            prefer_discrete_gpu: true,
            min_memory: None,
            max_memory: None,
            custom_info: "Dacite".to_string(),
            additional_jvm: None,
            jvm_compatibility: JvmCompatibility::Complete,
            game_integrity: GameIntegrity::Complete,
            additional_game: String::new(),
        }
    }
}

fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

/// 实例 `launch` 段的类型化覆盖层。
///
/// 普通字段用 `Option<T>`：缺省表示继承全局，出现即覆盖。
/// 全局可空字段用 `Option<Option<T>>`：缺省继承，显式 `null` 表示覆盖成 `None`，值表示覆盖。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LaunchOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub java: Option<JavaChoice>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub account: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_isolation: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fullscreen: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_height: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub quick_play: Option<Option<QuickPlayConfig>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_priority: Option<ProcessPriority>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefer_discrete_gpu: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub min_memory: Option<Option<u32>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub max_memory: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_info: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub additional_jvm: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jvm_compatibility: Option<JvmCompatibility>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game_integrity: Option<GameIntegrity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_game: Option<String>,
}

impl LaunchOverrides {
    /// 把覆盖层应用到全局启动配置上。
    pub fn apply(&self, base: &LaunchConfig) -> LaunchConfig {
        let mut launch = base.clone();
        if let Some(value) = &self.java {
            launch.java = value.clone();
        }
        if let Some(value) = &self.account {
            launch.account = value.clone();
        }
        if let Some(value) = self.version_isolation {
            launch.version_isolation = value;
        }
        if let Some(value) = self.fullscreen {
            launch.fullscreen = value;
        }
        if let Some(value) = self.window_width {
            launch.window_width = value;
        }
        if let Some(value) = self.window_height {
            launch.window_height = value;
        }
        if let Some(value) = &self.quick_play {
            launch.quick_play = value.clone();
        }
        if let Some(value) = self.process_priority {
            launch.process_priority = value;
        }
        if let Some(value) = self.prefer_discrete_gpu {
            launch.prefer_discrete_gpu = value;
        }
        if let Some(value) = self.min_memory {
            launch.min_memory = value;
        }
        if let Some(value) = self.max_memory {
            launch.max_memory = value;
        }
        if let Some(value) = &self.custom_info {
            launch.custom_info = value.clone();
        }
        if let Some(value) = &self.additional_jvm {
            launch.additional_jvm = value.clone();
        }
        if let Some(value) = self.jvm_compatibility {
            launch.jvm_compatibility = value;
        }
        if let Some(value) = self.game_integrity {
            launch.game_integrity = value;
        }
        if let Some(value) = &self.additional_game {
            launch.additional_game = value.clone();
        }
        launch
    }
}

/// 已知的实例 `launch` 覆盖字段。
pub(crate) const LAUNCH_OVERRIDE_FIELDS: &[&str] = &[
    "java",
    "account",
    "version_isolation",
    "fullscreen",
    "window_width",
    "window_height",
    "quick_play",
    "process_priority",
    "prefer_discrete_gpu",
    "min_memory",
    "max_memory",
    "custom_info",
    "additional_jvm",
    "jvm_compatibility",
    "game_integrity",
    "additional_game",
];
