//! 全局配置读写、恢复写回与实例配置入口。

mod file;
pub(super) mod instance;
mod recovery;

pub use instance::{
    clear_instance_category, instance_config_path, read_instance_category,
    read_instance_category_sync, write_instance_category, write_instance_launch,
};

use std::path::{Path, PathBuf};

use anyhow::Result;
use dmcl_mcmeta::layout::absolute;

use crate::config::model::Config;
use crate::config::warning::{ConfigError, ConfigWarning};

use file::backup_file;
use file::backup_file_sync;

/// 一次配置加载的结果。
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    /// 已经逐项回退成默认值的配置。
    pub config: Config,
    /// 加载中发现的问题；`None` 表示配置完全正常。
    pub error: Option<ConfigError>,
}

/// 恢复时原文件的备份结果与修复后配置的写回结果。
type RecoveryOutcome = (Option<Result<PathBuf, String>>, Option<Result<(), String>>);

impl Config {
    /// 配置文件路径：`<平台配置目录>/dmcl/dmcl.json`。
    ///
    /// 基准目录来自 [`dirs`]：
    ///
    /// * Linux —— `$XDG_CONFIG_HOME` 或 `~/.config`
    /// * Windows —— `%APPDATA%`
    /// * macOS —— `~/Library/Application Support`
    pub fn path() -> PathBuf {
        match dirs::config_dir() {
            Some(base) => absolute(base.join("dmcl").join("dmcl.json")),
            // 极端环境下拿不到平台配置目录时，回落到当前目录下的 dmcl/dmcl.json
            None => absolute(Path::new("dmcl").join("dmcl.json")),
        }
    }

    /// 读配置（文件不存在就用默认值）。
    ///
    /// 解析是严格的：坏字段只回退该字段，坏条目只丢弃该条目，其余配置保留；发现任何问题
    /// 时先把原文件备份成同目录的 `dmcl.json.bak-*`，再把修复后的配置写回（无法恢复时
    /// 写回默认配置），备份与写回结果一起汇总到 [`LoadedConfig::error`] 里交给前端展示。
    /// 备份失败时不覆盖原文件。
    pub async fn load(path: Option<&Path>) -> LoadedConfig {
        let path = path.map(Path::to_path_buf).unwrap_or_else(Self::path);
        match tokio::fs::read_to_string(&path).await {
            Ok(text) => {
                let (config, warnings) = recovery::parse_config(&text);
                if warnings.is_empty() {
                    return Self::into_loaded(config, path, warnings, None, None);
                }
                let (backup, write_back) = backup_and_write_config(&path, &config).await;
                Self::into_loaded(config, path, warnings, backup, write_back)
            }
            // 文件不存在就是首次启动，不需要警告。
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Self::into_loaded(Config::default(), path, Vec::new(), None, None)
            }
            Err(err) => {
                let warnings = vec![ConfigWarning::whole_defaulted(format!(
                    "无法读取配置文件：{err}"
                ))];
                let config = Config::default();
                let (backup, write_back) = backup_and_write_config(&path, &config).await;
                Self::into_loaded(config, path, warnings, backup, write_back)
            }
        }
    }

    /// [`Config::load`] 的同步版本，只在**启动时**读一次配置。
    ///
    /// GUI 必须在 GLib 主循环启动前拿到配置，CLI 也走同一份；其余地方都用 [`Config::load`]。
    pub fn load_sync(path: Option<&Path>) -> LoadedConfig {
        let path = path.map(Path::to_path_buf).unwrap_or_else(Self::path);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let (config, warnings) = recovery::parse_config(&text);
                if warnings.is_empty() {
                    return Self::into_loaded(config, path, warnings, None, None);
                }
                let (backup, write_back) = backup_and_write_config_sync(&path, &config);
                Self::into_loaded(config, path, warnings, backup, write_back)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Self::into_loaded(Config::default(), path, Vec::new(), None, None)
            }
            Err(err) => {
                let warnings = vec![ConfigWarning::whole_defaulted(format!(
                    "无法读取配置文件：{err}"
                ))];
                let config = Config::default();
                let (backup, write_back) = backup_and_write_config_sync(&path, &config);
                Self::into_loaded(config, path, warnings, backup, write_back)
            }
        }
    }

    /// 把警告包成 [`LoadedConfig`]（`load` / `load_sync` 共用）。
    fn into_loaded(
        config: Self,
        path: PathBuf,
        warnings: Vec<ConfigWarning>,
        backup: Option<Result<PathBuf, String>>,
        write_back: Option<Result<(), String>>,
    ) -> LoadedConfig {
        let error = (!warnings.is_empty()).then_some(ConfigError {
            path,
            backup,
            write_back,
            warnings,
        });
        LoadedConfig { config, error }
    }

    /// 测试用包装：只关心配置与警告。
    #[cfg(test)]
    pub(crate) fn parse(text: &str) -> (Self, Vec<ConfigWarning>) {
        recovery::parse_config(text)
    }

    /// 持久化整份配置。
    ///
    /// 先写同目录的临时文件，再 rename 覆盖，读者不会看到半截 JSON。
    pub async fn save(&self) -> Result<()> {
        self.save_to(&Self::path()).await
    }

    pub(super) async fn save_to(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        file::write_atomic(path, &text).await
    }

    /// [`Config::save_to`] 的同步版本，给启动时同步加载配置后的写回用。
    pub(super) fn save_to_sync(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        file::write_atomic_sync(path, &text)
    }
}

/// 备份全局配置原文件，再把修复后的配置写回；备份失败时不覆盖原文件。
async fn backup_and_write_config(path: &Path, config: &Config) -> RecoveryOutcome {
    let backup = Some(match backup_file(path).await {
        Ok(backup) => Ok(backup),
        Err(err) => Err(err.to_string()),
    });
    let write_back = if backup.as_ref().is_some_and(Result::is_ok) {
        Some(config.save_to(path).await.map_err(|err| format!("{err:#}")))
    } else {
        None
    };
    (backup, write_back)
}

fn backup_and_write_config_sync(path: &Path, config: &Config) -> RecoveryOutcome {
    let backup = Some(match backup_file_sync(path) {
        Ok(backup) => Ok(backup),
        Err(err) => Err(err.to_string()),
    });
    let write_back = if backup.as_ref().is_some_and(Result::is_ok) {
        Some(config.save_to_sync(path).map_err(|err| format!("{err:#}")))
    } else {
        None
    };
    (backup, write_back)
}
