//! 配置加载警告与错误汇总。

use std::path::PathBuf;

/// 配置加载中发现的问题汇总（可能有多条）。
#[derive(Debug, Clone)]
pub struct ConfigError {
    /// 出问题的配置文件。
    pub path: PathBuf,
    /// 需要恢复时原文件的备份结果：成功为备份路径，失败为原因；未尝试时为 `None`。
    pub backup: Option<Result<PathBuf, String>>,
    /// 修复后配置的写回结果：成功为 `Ok(())`，失败为原因；未尝试时为 `None`。
    pub write_back: Option<Result<(), String>>,
    /// 逐条给用户看的警告。
    pub warnings: Vec<ConfigWarning>,
}

/// 一条配置警告：只描述出问题的路径、处理方式和原因，具体文案由前端拼接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigWarning {
    /// 出问题的配置路径，例如 `launch.window_width`、`minecraft.roots[0]`；
    /// 整份配置或整份实例配置为 `None`。
    pub path: Option<String>,
    /// 配置的恢复方式。
    pub action: WarningAction,
    /// 底层原因，例如 serde 的字段错误。
    pub reason: String,
}

/// 配置警告的处理方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarningAction {
    /// 字段、配置段或整份配置回退默认值。
    Defaulted,
    /// 未知配置项、未知配置段或非法条目被忽略。
    Ignored,
    /// 选择项或跨字段一致性被自动修复。
    Repaired,
    /// 实例配置项或整份实例配置回退到全局配置。
    FallbackGlobal,
}

impl ConfigWarning {
    pub(crate) fn defaulted(path: Option<impl Into<String>>, reason: impl Into<String>) -> Self {
        Self {
            path: path.map(Into::into),
            action: WarningAction::Defaulted,
            reason: reason.into(),
        }
    }

    pub(crate) fn whole_defaulted(reason: impl Into<String>) -> Self {
        Self::defaulted(None::<String>, reason)
    }

    pub(crate) fn ignored(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: Some(path.into()),
            action: WarningAction::Ignored,
            reason: reason.into(),
        }
    }

    pub(crate) fn repaired(path: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            path: Some(path.into()),
            action: WarningAction::Repaired,
            reason: reason.into(),
        }
    }

    pub(crate) fn fallback_global(
        path: Option<impl Into<String>>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            path: path.map(Into::into),
            action: WarningAction::FallbackGlobal,
            reason: reason.into(),
        }
    }

    pub(crate) fn whole_fallback_global(reason: impl Into<String>) -> Self {
        Self::fallback_global(None::<String>, reason)
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "配置文件 {} 有 {} 处问题",
            self.path.display(),
            self.warnings.len()
        )
    }
}

impl std::error::Error for ConfigError {}
