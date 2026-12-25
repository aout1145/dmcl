//! 配置。
//!
//! 解析与合并全交给 `serde`：嵌套结构体直接对应嵌套 JSON，`#[serde(default)]`
//! 表示「缺键保留默认值」。**配置按字段 / 条目严格解析**：坏字段只回退该字段，动态表里的
//! 坏条目只丢弃该条目，未知字段与未知段忽略并产生警告，其余配置保留。需要恢复时先备份原
//! 文件，再把修复后的配置写回；无法恢复的问题把整份配置回退成默认值并写回。
//! `format` 字段区分大版本格式，供稳定版做大版本迁移；nightly 的日常结构变化直接靠
//! 严格解析失败后备份恢复。实例配置缺少 `format` 按当前版本恢复并警告；读取实例配置发现
//! 可恢复字段问题或无法解析时同样先备份原文件，再写回修复结果或默认配置。
//!
//! **没有全局 `config` 变量**：[`Config`] 就是一个普通值；CLI 直接拿着它，GUI 把它放进
//! `gtk4::app::config_store` 的共享仓库、给各页面发只读句柄。各业务 crate 都不知道配置
//! 文件的存在（见各自的 `*Options`）。
//!
//! 全局配置分为 `format` 与 `launch` / `accounts` / `javas` / `minecraft_roots` /
//! `minecraft_root` / `download` / `gtk4` / `launcher` 八部分；每个实例还可以在
//! `<minecraft_root>/versions/<version_name>/.dmcl/dmcl.json` 里写 `format`、`launch` 覆盖层和
//! `instance` 元数据（目前是分类 `instance.category`）。
//!
//! ```json
//! {
//!   "format": 1,
//!   "launch": { "java": "autoselect", "account": "steve", … },
//!   "accounts": { "steve": { "type": "offline", "username": "Steve" } },
//!   "javas": {
//!     "jdk-17": {
//!       "path": "/usr/lib/jvm/java-17/bin",
//!       "major": 17,
//!       "arch": "x86_64"
//!     }
//!   },
//!   "minecraft_roots": {
//!     "官方启动器": "…"
//!   },
//!   "minecraft_root": "官方启动器",
//!   "download": { "max_connections": 64, "skip_music": false, "java": "autoselect",
//!                 "curseforge_api_key": null,
//!                 "enable_http_cache": true, "enable_file_hash_cache": true, … },
//!   "gtk4": { "theme": "system", "accent": "system", "font_scale": 100,
//!             "renderer": "auto", "window_width": 960, "window_height": 640,
//!             "window_maximized": false },
//!   "launcher": { "update_channel": "stable", "auto_check_updates": true }
//! }
//! ```
//!
//! 动态表（`accounts` / `javas` / `minecraft_roots`）用 [`IndexMap`] 保存，顺序与配置文件一致。
//!
//! 各配置段的默认值、解析与校验分散在 `account.rs` / `java.rs` / `root.rs` /
//! `launch.rs` / `download.rs` / `gtk4.rs` / `launcher.rs`；本模块只负责整份文档的读写、
//! 格式版本、恢复备份与跨段编排。

mod account;
mod download;
mod gtk4;
mod instance;
mod java;
mod launch;
mod launcher;
mod root;

pub use account::AccountConfig;
pub(crate) use account::{KeyringTokenStore, unique_account_name};
pub use download::DownloadConfig;
pub use gtk4::{FONT_SCALE_MAX, FONT_SCALE_MIN, Gtk4Accent, Gtk4Config, Gtk4Renderer, Gtk4Theme};
pub use instance::{
    clear_instance_category, instance_config_path, read_instance_category,
    read_instance_category_sync, write_instance_category, write_instance_launch,
};
pub use java::{
    JavaChoice, JavaConfig, JavaConfigs, configs_from_details, merge_javas, same_java_path,
    unique_java_name,
};
#[cfg(feature = "gtk4")]
pub(crate) use java::{configured_java, scan_configs};
pub(crate) use java::{invalid_java_names, resolve_from_config};
pub use launch::{
    GameIntegrity, JvmCompatibility, LaunchConfig, LoadedInstanceConfig, ProcessPriority,
    QuickPlayConfig, QuickPlayTarget,
};
pub use launcher::{LauncherConfig, UpdateChannel};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use dmcl_game::GameFilesOptions;
use dmcl_install::InstallOptions;
use dmcl_java::JreAutoInstall;
use dmcl_mcmeta::layout::absolute;
use dmcl_mirror::Source;
use indexmap::IndexMap;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 当前配置文件格式版本；大版本做结构迁移时递增。
pub const CONFIG_FORMAT: u64 = 1;

/// 实例 `.dmcl/dmcl.json` 的格式版本；独立于全局配置，便于各自按大版本迁移。
pub const INSTANCE_CONFIG_FORMAT: u64 = 1;

/// 整份全局配置文档。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub format: u64,
    pub launch: LaunchConfig,
    pub accounts: IndexMap<String, AccountConfig>,
    pub javas: JavaConfigs,
    /// 具名根目录：名字 → 原始路径。顺序与配置文件一致。
    pub minecraft_roots: IndexMap<String, PathBuf>,
    pub minecraft_root: String,
    pub download: DownloadConfig,
    pub gtk4: Gtk4Config,
    pub launcher: LauncherConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format: CONFIG_FORMAT,
            launch: LaunchConfig::default(),
            accounts: account::default_accounts(),
            javas: JavaConfigs::new(),
            minecraft_roots: root::default_roots(),
            minecraft_root: root::OFFICIAL_ROOT_NAME.to_string(),
            download: DownloadConfig::default(),
            gtk4: Gtk4Config::default(),
            launcher: LauncherConfig::default(),
        }
    }
}

/// 一次配置加载的结果。
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    /// 已经逐项回退成默认值的配置。
    pub config: Config,
    /// 加载中发现的问题；`None` 表示配置完全正常。
    pub error: Option<ConfigError>,
}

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

/// 一条配置警告：只描述出问题的位置、处理方式和原因，具体文案由前端拼接。
#[derive(Debug, Clone)]
pub struct ConfigWarning {
    pub action: ConfigWarningAction,
    /// 底层错误原因，例如 `invalid value: integer `-1`, expected u32`。
    pub reason: String,
}

/// 配置警告的位置与处理方式。
#[derive(Debug, Clone)]
pub enum ConfigWarningAction {
    /// 整份配置无法解析，回退默认值。
    WholeConfigDefault,
    /// 实例配置不可用，回退到全局 `launch`。
    InstanceFallback,
    /// 配置段不是 JSON 对象，整段回退默认值。
    SectionDefault { section: String },
    /// 不认识的配置段，已忽略。
    SectionIgnored { section: String },
    /// 配置项无法解析，回退默认值。
    FieldDefault { key: String, value: Value },
    /// 实例配置项无法解析，回退到全局值。
    FieldGlobal { key: String, value: Value },
    /// 不认识的配置项，已忽略。
    FieldIgnored { key: String },
    /// 动态表里的条目无法解析，已忽略。
    FieldInvalid { key: String },
    /// 选择项失效后的明确修复；`message` 是紧跟配置项名称的说明。
    Repaired { key: String, message: String },
}

impl ConfigWarning {
    /// 出问题的配置项 / 配置段；整份配置或实例级回退时为 `None`。
    pub fn key(&self) -> Option<&str> {
        match &self.action {
            ConfigWarningAction::WholeConfigDefault | ConfigWarningAction::InstanceFallback => None,
            ConfigWarningAction::SectionDefault { section }
            | ConfigWarningAction::SectionIgnored { section } => Some(section),
            ConfigWarningAction::FieldDefault { key, .. }
            | ConfigWarningAction::FieldGlobal { key, .. }
            | ConfigWarningAction::FieldIgnored { key }
            | ConfigWarningAction::FieldInvalid { key }
            | ConfigWarningAction::Repaired { key, .. } => Some(key),
        }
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

/// 「整份配置回退默认值」类的警告（读取失败 / JSON 语法 / 顶层结构 / 格式版本）。
fn whole_default_warning(reason: String) -> ConfigWarning {
    ConfigWarning {
        action: ConfigWarningAction::WholeConfigDefault,
        reason,
    }
}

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
                let (config, warnings) = Self::parse_with_recovery(&text);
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
                let warnings = vec![whole_default_warning(format!("无法读取配置文件：{err}"))];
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
                let (config, warnings) = Self::parse_with_recovery(&text);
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
                let warnings = vec![whole_default_warning(format!("无法读取配置文件：{err}"))];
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

    /// 解析配置文本（`load` / `load_sync` 共用）。
    ///
    /// 返回解析结果与警告列表。逐字段 / 逐条目严格解析：坏字段回退默认值、坏条目丢弃，
    /// 未知字段与未知段忽略并产生警告。
    fn parse_with_recovery(text: &str) -> (Self, Vec<ConfigWarning>) {
        let mut warnings = Vec::new();
        let value: serde_json::Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(err) => {
                warnings.push(whole_default_warning(format!("无法解析 JSON：{err}")));
                return (Self::default(), warnings);
            }
        };
        let serde_json::Value::Object(mut sections) = value else {
            warnings.push(whole_default_warning(
                "配置文件的顶层不是 JSON 对象".to_string(),
            ));
            return (Self::default(), warnings);
        };

        let format = match sections.remove("format") {
            None => {
                warnings.push(ConfigWarning {
                    action: ConfigWarningAction::Repaired {
                        key: "format".to_string(),
                        message: format!("缺少格式版本，已按当前格式版本 {} 处理", CONFIG_FORMAT),
                    },
                    reason: format!("当前配置格式版本为 {CONFIG_FORMAT}"),
                });
                Some(CONFIG_FORMAT)
            }
            Some(serde_json::Value::Number(number)) => number.as_u64(),
            Some(_) => None,
        };
        let Some(format) = format else {
            warnings.push(whole_default_warning("配置项「format」不合法".to_string()));
            return (Self::default(), warnings);
        };
        if format > CONFIG_FORMAT {
            warnings.push(whole_default_warning(format!(
                "配置格式版本 {format} 高于当前支持的 {CONFIG_FORMAT}，可能由更新版本写入"
            )));
            return (Self::default(), warnings);
        }
        let sections = if format < CONFIG_FORMAT {
            match migrate_config(sections, format) {
                Ok(migrated) => migrated,
                Err(reason) => {
                    warnings.push(whole_default_warning(reason));
                    return (Self::default(), warnings);
                }
            }
        } else {
            sections
        };

        let mut config = Self::default();
        let mut unknown = Vec::new();
        for (section, body) in sections {
            match section.as_str() {
                "launch" => {
                    config.launch =
                        parse_struct_section("launch", body, config.launch, &mut warnings);
                }
                "download" => {
                    config.download = parse_struct_section(
                        "download",
                        strip_legacy_download_fields(body),
                        config.download,
                        &mut warnings,
                    );
                }
                "gtk4" => {
                    config.gtk4 = parse_struct_section("gtk4", body, config.gtk4, &mut warnings);
                }
                "launcher" => {
                    config.launcher =
                        parse_struct_section("launcher", body, config.launcher, &mut warnings);
                }
                "accounts" => {
                    config.accounts = parse_table("accounts", body, config.accounts, &mut warnings);
                }
                "javas" => {
                    config.javas = parse_table("javas", body, config.javas, &mut warnings);
                }
                "minecraft_roots" => {
                    config.minecraft_roots = parse_table(
                        "minecraft_roots",
                        body,
                        config.minecraft_roots,
                        &mut warnings,
                    );
                }
                "minecraft_root" => {
                    config.minecraft_root =
                        parse_root_name(body, config.minecraft_root, &mut warnings);
                }
                _ => unknown.push(section),
            }
        }
        for section in unknown {
            warnings.push(ConfigWarning {
                action: ConfigWarningAction::SectionIgnored { section },
                reason: "未知配置段".to_string(),
            });
        }
        warnings.extend(config.validate_selections());
        (config, warnings)
    }

    /// 测试用包装：只关心配置与警告。
    #[cfg(test)]
    fn parse(text: &str) -> (Self, Vec<ConfigWarning>) {
        Self::parse_with_recovery(text)
    }

    /// 校验全局选择项：根目录、账户、Java。失效项会按旧行为修复并产生明确警告。
    fn validate_selections(&mut self) -> Vec<ConfigWarning> {
        let mut warnings = self.validate_roots();
        warnings.extend(launch::validate_launch_choices(
            &mut self.launch,
            &self.accounts,
            &self.javas,
        ));
        warnings.extend(java::validate_download_selection(
            &mut self.download,
            &self.javas,
        ));
        warnings
    }

    /// 持久化整份配置。
    ///
    /// 先写同目录的临时文件，再 rename 覆盖，读者不会看到半截 JSON。
    pub async fn save(&self) -> Result<()> {
        self.save_to(&Self::path()).await
    }

    async fn save_to(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .with_context(|| format!("无法创建配置目录 {}", parent.display()))?;
            restrict_dir(parent)
                .await
                .with_context(|| format!("无法设置配置目录权限 {}", parent.display()))?;
        }

        // 先写同目录的临时文件，再 rename 覆盖：读者只会看到旧文件或完整的新文件。
        let temp = temp_path(path);
        let result = async {
            tokio::fs::write(&temp, text).await?;
            restrict_file(&temp).await?;
            tokio::fs::rename(&temp, path).await
        }
        .await;
        if let Err(err) = result {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(err).with_context(|| format!("无法写入配置文件 {}", path.display()));
        }
        Ok(())
    }

    /// [`Config::save_to`] 的同步版本，给启动时同步加载配置后的写回用。
    fn save_to_sync(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("无法创建配置目录 {}", parent.display()))?;
            restrict_dir_sync(parent)
                .with_context(|| format!("无法设置配置目录权限 {}", parent.display()))?;
        }

        let temp = temp_path(path);
        let result = (|| -> std::io::Result<()> {
            std::fs::write(&temp, text)?;
            restrict_file_sync(&temp)?;
            std::fs::rename(&temp, path)
        })();
        if let Err(err) = result {
            let _ = std::fs::remove_file(&temp);
            return Err(err).with_context(|| format!("无法写入配置文件 {}", path.display()));
        }
        Ok(())
    }

    /// 配置 + 下载源 → 文件物化选项。
    pub fn game_files_options(&self, source: Source) -> GameFilesOptions {
        GameFilesOptions {
            source,
            download: self.download_options(),
            skip_music: self.download.skip_music,
        }
    }

    /// 安装流程的 JRE 安装位置：官方 runtime 目录，取不到时回退到 `<root>/runtime`。
    pub fn install_jre_auto_install(&self, root: &Path) -> JreAutoInstall {
        let runtime_root =
            dmcl_java::official_runtime_root().unwrap_or_else(|| root.join("runtime"));
        JreAutoInstall::new(runtime_root)
    }

    /// 启动流程的 JRE 安装位置：只有「自动选择 + 检查并补全」才允许自动下载。
    pub fn launch_jre_auto_install(&self, launch: &LaunchConfig) -> Option<JreAutoInstall> {
        if launch.java.is_auto() && launch.jvm_compatibility == JvmCompatibility::Complete {
            dmcl_java::official_runtime_root().map(JreAutoInstall::new)
        } else {
            None
        }
    }

    /// 配置 + 下载源 → [`InstallOptions`]。
    ///
    /// 安装器 processor 用的 Java 由 `download.java` 选择，与 `launch.java` 无关；
    /// 找不到匹配 Java 时总是尝试下载 JRE。
    pub fn install_options(&self, source: Source, root: &Path) -> Result<InstallOptions> {
        Ok(InstallOptions::new(
            root.to_path_buf(),
            self.game_files_options(source),
            Arc::new(java::InstallJavaResolver::new(
                self.download.java.clone(),
                self.javas.clone(),
            )),
            self.install_jre_auto_install(root),
        ))
    }
}

/// 原子写用的临时文件：目标同目录的 `<stem>.<pid>.<ext>`。
///
/// 例：`dmcl.json` → `dmcl.<pid>.json`。不同进程的 PID 不同，不会争用同一个临时文件。
fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_stem().map_or_else(
        || std::ffi::OsString::from("dmcl"),
        |stem| stem.to_os_string(),
    );
    name.push(format!(".{}", std::process::id()));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

/// 收紧目录权限；Unix 下仅当前用户可读写执行。
async fn restrict_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).await?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 收紧文件权限；Unix 下仅当前用户可读写。
async fn restrict_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).await?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 收紧目录权限；Unix 下仅当前用户可读写执行。
fn restrict_dir_sync(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 收紧文件权限；Unix 下仅当前用户可读写。
fn restrict_file_sync(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 旧版本曾把内容下载方式写在 `download` 段；读取时静默忽略，保存也不再写出。
fn strip_legacy_download_fields(body: Value) -> Value {
    match body {
        Value::Object(mut fields) => {
            fields.remove("content_download_mode");
            Value::Object(fields)
        }
        other => other,
    }
}

/// 解析实例配置的 `format`：读取与写入时缺省按当前版本处理（解析实例会额外发出修复警告），
/// 其它版本都拒绝。
pub(super) fn validate_instance_format(format: Option<&Value>) -> std::result::Result<(), String> {
    let version = match format {
        None => return Ok(()),
        Some(Value::Number(number)) => number.as_u64(),
        Some(_) => None,
    };
    match version {
        Some(version) if version == INSTANCE_CONFIG_FORMAT => Ok(()),
        Some(version) => Err(format!(
            "实例配置格式版本 {version} 不受当前版本支持（当前为 {INSTANCE_CONFIG_FORMAT}）"
        )),
        None => Err("实例配置的「format」不合法".to_string()),
    }
}

/// 解析结构体配置段：逐字段严格校验，坏字段只回退该字段，未知字段忽略并警告。
fn parse_struct_section<T>(
    section: &str,
    body: serde_json::Value,
    fallback: T,
    warnings: &mut Vec<ConfigWarning>,
) -> T
where
    T: DeserializeOwned + Serialize,
{
    let serde_json::Value::Object(entries) = body else {
        warnings.push(ConfigWarning {
            action: ConfigWarningAction::SectionDefault {
                section: section.to_string(),
            },
            reason: "该段不是 JSON 对象".to_string(),
        });
        return fallback;
    };
    parse_struct_fields(
        entries,
        fallback,
        warnings,
        section,
        "未知配置项",
        |key, value, reason| ConfigWarning {
            action: ConfigWarningAction::FieldDefault { key, value },
            reason,
        },
    )
}

/// 把对象字段逐个合并到 `fallback` 的序列化结果上。
///
/// 依赖 `T` 的字段都能完整序列化，且 `T` 拒绝未知字段（整段解析成功时可直接返回）。
fn parse_struct_fields<T>(
    entries: serde_json::Map<String, Value>,
    fallback: T,
    warnings: &mut Vec<ConfigWarning>,
    key_prefix: &str,
    unknown_reason: &str,
    field_warning: impl Fn(String, Value, String) -> ConfigWarning,
) -> T
where
    T: DeserializeOwned + Serialize,
{
    let Ok(Value::Object(mut current)) = serde_json::to_value(&fallback) else {
        return fallback;
    };

    let mut candidate = current.clone();
    let mut has_unknown = false;
    for (field, raw) in &entries {
        if current.contains_key(field.as_str()) {
            candidate.insert(field.clone(), raw.clone());
        } else {
            has_unknown = true;
        }
    }
    if !has_unknown && let Ok(value) = serde_json::from_value::<T>(Value::Object(candidate)) {
        return value;
    }

    for (field, raw) in entries {
        let key = format!("{key_prefix}.{field}");
        if !current.contains_key(field.as_str()) {
            warnings.push(ConfigWarning {
                action: ConfigWarningAction::FieldIgnored { key },
                reason: unknown_reason.to_string(),
            });
            continue;
        }
        let fallback_value = current[field.as_str()].clone();
        let mut candidate = current.clone();
        candidate.insert(field, raw);
        match serde_json::from_value::<T>(Value::Object(candidate)) {
            Ok(value) => match serde_json::to_value(value) {
                Ok(Value::Object(object)) => current = object,
                _ => warnings.push(field_warning(
                    key,
                    fallback_value,
                    "无法写回配置".to_string(),
                )),
            },
            Err(err) => warnings.push(field_warning(key, fallback_value, err.to_string())),
        }
    }

    serde_json::from_value::<T>(Value::Object(current)).expect("逐字段恢复后的配置应当可以反序列化")
}

/// 解析动态表：逐条严格校验，坏条目丢弃，其余条目保留并保持文件顺序。
fn parse_table<T>(
    section: &str,
    body: serde_json::Value,
    fallback: IndexMap<String, T>,
    warnings: &mut Vec<ConfigWarning>,
) -> IndexMap<String, T>
where
    T: DeserializeOwned,
{
    let serde_json::Value::Object(entries) = body else {
        warnings.push(ConfigWarning {
            action: ConfigWarningAction::SectionDefault {
                section: section.to_string(),
            },
            reason: "该段不是 JSON 对象".to_string(),
        });
        return fallback;
    };
    let mut table = IndexMap::with_capacity(entries.len());
    for (name, raw) in entries {
        match serde_json::from_value::<T>(raw) {
            Ok(value) => {
                table.insert(name, value);
            }
            Err(err) => {
                warnings.push(ConfigWarning {
                    action: ConfigWarningAction::FieldInvalid {
                        key: format!("{section}.{name}"),
                    },
                    reason: err.to_string(),
                });
            }
        }
    }
    table
}

/// 解析 `minecraft_root`：必须是字符串，否则回退默认值并警告。
fn parse_root_name(
    body: serde_json::Value,
    fallback: String,
    warnings: &mut Vec<ConfigWarning>,
) -> String {
    match serde_json::from_value::<String>(body) {
        Ok(name) => name,
        Err(err) => {
            warnings.push(ConfigWarning {
                action: ConfigWarningAction::FieldDefault {
                    key: "minecraft_root".to_string(),
                    value: serde_json::Value::String(fallback.clone()),
                },
                reason: err.to_string(),
            });
            fallback
        }
    }
}

/// 大版本更新时把旧格式文档迁移到当前结构。
///
/// nightly 的日常结构改动不写迁移，直接靠严格解析失败后备份恢复；只有稳定版大版本
/// 需要保留升级路径时，才在这里增加从旧 `format` 到新格式的分支。
fn migrate_config(
    _sections: serde_json::Map<String, serde_json::Value>,
    from: u64,
) -> std::result::Result<serde_json::Map<String, serde_json::Value>, String> {
    Err(format!("不支持的配置格式版本 {from}"))
}

/// 备份文件名：`<原名>.bak-<pid>-<时间戳>[-N]`，避免覆盖已有备份。
fn backup_path(path: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let name = path.file_name().map_or_else(
        || "dmcl.json".to_string(),
        |name| name.to_string_lossy().to_string(),
    );
    let base = path.with_file_name(format!("{name}.bak-{}-{stamp}", std::process::id()));
    if !base.exists() {
        return base;
    }
    let mut suffix = 1;
    loop {
        let candidate = path.with_file_name(format!(
            "{name}.bak-{}-{stamp}.{suffix}",
            std::process::id()
        ));
        if !candidate.exists() {
            return candidate;
        }
        suffix += 1;
    }
}

/// 恢复时原文件的备份结果与修复后配置的写回结果。
type RecoveryOutcome = (Option<Result<PathBuf, String>>, Option<Result<(), String>>);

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

async fn backup_file(path: &Path) -> std::io::Result<PathBuf> {
    let backup = backup_path(path);
    tokio::fs::copy(path, &backup).await?;
    restrict_file(&backup).await?;
    Ok(backup)
}

fn backup_file_sync(path: &Path) -> std::io::Result<PathBuf> {
    let backup = backup_path(path);
    std::fs::copy(path, &backup)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(backup)
}

/// 每个测试独占的临时目录。
#[cfg(test)]
pub(crate) fn temp_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("dmcl-config-{label}-{}", std::process::id()))
}

/// 测试里取得某个实例的锁。
#[cfg(test)]
pub(crate) async fn lock_instance(root: &Path, name: &str) -> dmcl_game::InstanceLock {
    dmcl_game::InstanceLock::acquire(&dmcl_game::VersionRef::new(
        root.to_path_buf(),
        name.to_string(),
    ))
    .await
}

#[cfg(test)]
mod tests {
    use super::root::OFFICIAL_ROOT_NAME;
    use super::*;
    use dmcl_mirror::MirrorPolicy;

    #[test]
    fn the_global_config_lives_in_a_dmcl_directory() {
        assert!(Config::path().ends_with(Path::new("dmcl").join("dmcl.json")));
    }

    #[tokio::test]
    async fn save_is_atomic_and_leaves_no_temporary_file() {
        let dir = temp_dir("atomic");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("dmcl.json");

        Config::default().save_to(&path).await.unwrap();

        let temp = dir.join(format!("dmcl.{}.json", std::process::id()));
        assert_eq!(temp_path(&path), temp);
        assert!(!temp.exists());
        let saved: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved.launch.window_width,
            Config::default().launch.window_width
        );

        // 让临时文件路径先被目录占住，写入必然失败；旧文件必须保持完整。
        std::fs::write(&path, r#"{"launch":{"window_width":1024}}"#).unwrap();
        std::fs::create_dir_all(&temp).unwrap();
        assert!(Config::default().save_to(&path).await.is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"launch":{"window_width":1024}}"#
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_the_global_layout() {
        let text = r#"{
            "format": 1,
            "launch": {
                "java": "jdk",
                "account": "steve",
                "window_width": 1280,
                "quick_play": { "target": "realms", "value": "1234" },
                "process_priority": "high"
            },
            "accounts": {
                "steve": { "type": "offline", "username": "Steve" }
            },
            "javas": {
                "jdk": {
                    "path": "/usr/lib/jvm/java-17/bin",
                    "major": 17,
                    "arch": "x86_64"
                }
            },
            "minecraft_roots": { "test": "/mc" },
            "minecraft_root": "test",
            "download": {
                "mirror": "mirror-first",
                "skip_music": true,
                "curseforge_api_key": "custom-key",
                "enable_http_cache": false,
                "enable_file_hash_cache": false
            }
        }"#;
        let (config, warnings) = Config::parse(text);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.launch.java, JavaChoice::Named("jdk".to_string()));
        assert_eq!(config.launch.account.as_deref(), Some("steve"));
        assert_eq!(config.launch.window_width, 1280);
        assert_eq!(
            config.launch.quick_play,
            Some(QuickPlayConfig {
                target: QuickPlayTarget::Realms,
                value: "1234".to_string()
            })
        );
        assert_eq!(config.launch.process_priority, ProcessPriority::High);
        assert_eq!(
            config.accounts.get("steve"),
            Some(&AccountConfig::Offline {
                username: "Steve".to_string()
            })
        );
        assert_eq!(
            config.javas.get("jdk"),
            Some(&JavaConfig {
                path: PathBuf::from("/usr/lib/jvm/java-17/bin"),
                major: 17,
                arch: dmcl_mcmeta::os::Arch::X86_64,
            })
        );
        assert_eq!(config.root_path("test").unwrap(), absolute("/mc"));
        assert_eq!(config.minecraft_root, "test");
        assert_eq!(config.download.mirror, MirrorPolicy::MirrorFirst);
        assert!(config.download.skip_music);
        assert_eq!(
            config.download.curseforge_api_key.as_deref(),
            Some("custom-key")
        );
        assert!(!config.download.enable_http_cache);
        assert!(!config.download.enable_file_hash_cache);
    }

    #[test]
    fn gtk4_theme_reads_known_values_and_rejects_unknown_ones() {
        let (config, warnings) = Config::parse(r#"{"format":1,"gtk4": {"theme": "dark"}}"#);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.gtk4.theme, Gtk4Theme::Dark);

        let (config, warnings) = Config::parse(r#"{"format":1,"gtk4": {"theme": "sepia"}}"#);
        assert_eq!(config.gtk4.theme, Gtk4Theme::System);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0]
                .key()
                .is_some_and(|key| key.contains("gtk4.theme"))
        );
    }

    #[test]
    fn gtk4_accent_reads_known_values_and_rejects_unknown_ones() {
        let (config, warnings) = Config::parse(r#"{"format":1,"gtk4": {"accent": "green"}}"#);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.gtk4.accent, Gtk4Accent::Green);

        let (config, warnings) = Config::parse(r#"{"format":1,"gtk4": {"accent": "sepia"}}"#);
        assert_eq!(config.gtk4.accent, Gtk4Accent::FollowSystem);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0]
                .key()
                .is_some_and(|key| key.contains("gtk4.accent"))
        );
    }

    #[test]
    fn gtk4_font_scale_accepts_range_and_rejects_out_of_range() {
        for value in [FONT_SCALE_MIN, 100, FONT_SCALE_MAX] {
            let (config, warnings) = Config::parse(&format!(
                r#"{{"format":1,"gtk4": {{"font_scale": {value}}}}}"#
            ));
            assert!(warnings.is_empty(), "{warnings:?}");
            assert_eq!(config.gtk4.font_scale, value);
        }

        for value in [FONT_SCALE_MIN - 1, FONT_SCALE_MAX + 1] {
            let (config, warnings) = Config::parse(&format!(
                r#"{{"format":1,"gtk4": {{"font_scale": {value}}}}}"#
            ));
            assert_eq!(config.gtk4.font_scale, 100);
            assert_eq!(warnings.len(), 1);
            assert!(
                warnings[0]
                    .key()
                    .is_some_and(|key| key.contains("gtk4.font_scale"))
            );
        }
    }

    #[test]
    fn gtk4_renderer_reads_known_values_and_rejects_unknown_ones() {
        for (name, expected) in [
            ("auto", Gtk4Renderer::Auto),
            ("opengl", Gtk4Renderer::OpenGl),
            ("vulkan", Gtk4Renderer::Vulkan),
            ("cairo", Gtk4Renderer::Cairo),
        ] {
            let (config, warnings) = Config::parse(&format!(
                r#"{{"format":1,"gtk4": {{"renderer": "{name}"}}}}"#
            ));
            assert!(warnings.is_empty(), "{warnings:?}");
            assert_eq!(config.gtk4.renderer, expected);
        }

        let (config, warnings) = Config::parse(r#"{"format":1,"gtk4": {"renderer": "d3d12"}}"#);
        assert_eq!(config.gtk4.renderer, Gtk4Renderer::Auto);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0]
                .key()
                .is_some_and(|key| key.contains("gtk4.renderer"))
        );
    }

    #[test]
    fn launcher_settings_read_known_values_and_reject_unknown_ones() {
        let (config, warnings) = Config::parse(
            r#"{"format":1,"launcher": {"update_channel": "nightly", "auto_check_updates": false}}"#,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.launcher.update_channel, UpdateChannel::Nightly);
        assert!(!config.launcher.auto_check_updates);

        let (config, warnings) = Config::parse(
            r#"{"format":1,"launcher": {"update_channel": "beta", "auto_check_updates": 1}}"#,
        );
        assert_eq!(config.launcher.update_channel, UpdateChannel::default());
        assert!(config.launcher.auto_check_updates);
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("launcher.update_channel"))
        }));
        assert!(warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("launcher.auto_check_updates"))
        }));
    }

    #[test]
    fn update_channel_defaults_to_the_running_build_type() {
        let expected = if env!("DMCL_BUILD_CHANNEL") == "stable" {
            UpdateChannel::Stable
        } else {
            UpdateChannel::Nightly
        };
        assert_eq!(UpdateChannel::for_current_build(), expected);
        assert_eq!(LauncherConfig::default().update_channel, expected);
    }

    #[test]
    fn gtk4_window_state_reads_and_rejects_invalid_sizes() {
        let (config, warnings) = Config::parse(
            r#"{"format":1,"gtk4": {"window_width": 1280, "window_height": 800, "window_maximized": true}}"#,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.gtk4.window_width, 1280);
        assert_eq!(config.gtk4.window_height, 800);
        assert!(config.gtk4.window_maximized);

        let (config, warnings) = Config::parse(r#"{"format":1,"gtk4": {"window_width": -1}}"#);
        assert_eq!(config.gtk4.window_width, 960);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0]
                .key()
                .is_some_and(|key| key.contains("gtk4.window_width"))
        );
    }

    #[test]
    fn memory_fields_accept_null_and_explicit_numbers() {
        let (config, warnings) =
            Config::parse(r#"{"format":1,"launch": {"min_memory": null, "max_memory": 4096}}"#);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(config.launch.min_memory, None);
        assert_eq!(config.launch.max_memory, Some(4096));
    }

    #[test]
    fn invalid_fields_fall_back_individually_and_other_fields_survive() {
        let (config, warnings) = Config::parse(
            r#"{
                "format": 1,
                "launch": { "window_width": -1, "window_height": 720, "max_memory": -2048 },
                "download": { "max_connections": 8 }
            }"#,
        );
        assert_eq!(config.launch.window_width, 854);
        assert_eq!(config.launch.max_memory, None);
        assert_eq!(config.launch.window_height, 720);
        assert_eq!(config.download.max_connections, 8);
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("launch.window_width"))
        }));
        assert!(warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("launch.max_memory"))
        }));
        assert!(
            warnings
                .iter()
                .all(|warning| warning.reason.contains("invalid value"))
        );
    }

    #[test]
    fn old_sections_and_fields_are_ignored_with_warnings() {
        let (config, warnings) = Config::parse(
            r#"{
                "format": 1,
                "account": { "username": "steve" },
                "launch": {
                    "java_configs": { "jdk": "/usr/bin/java" },
                    "minecraft_root_path": "/mc",
                    "window_width": 1024
                },
                "download": { "i_dont_need_music": true }
            }"#,
        );
        assert_eq!(config.launch.window_width, 1024);
        assert!(config.launch.account.is_none());
        assert!(config.javas.is_empty());
        assert_eq!(config.minecraft_root, OFFICIAL_ROOT_NAME);
        assert!(!config.download.skip_music);
        assert_eq!(warnings.len(), 4);
        assert!(warnings.iter().any(|warning| {
            warning.key() == Some("account") && warning.reason == "未知配置段"
        }));
        assert!(warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("launch.java_configs"))
        }));
        assert!(warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("launch.minecraft_root_path"))
        }));
        assert!(warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("download.i_dont_need_music"))
        }));
    }

    #[test]
    fn configuration_round_trips_through_a_file() {
        let dir = temp_dir("roundtrip");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("dmcl.json");

        let mut config = Config::default();
        config.accounts.insert(
            "steve".to_string(),
            AccountConfig::Offline {
                username: "Steve".to_string(),
            },
        );
        config.launch.account = Some("steve".to_string());
        config.download.mirror = MirrorPolicy::MirrorFirst;
        config.download.skip_music = true;
        config
            .minecraft_roots
            .insert("test".to_string(), PathBuf::from("mc-root"));
        config.minecraft_root = "test".to_string();

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();

        let runtime = tokio::runtime::Runtime::new().unwrap();
        let loaded = runtime.block_on(Config::load(Some(&path)));
        assert!(loaded.error.is_none(), "{:?}", loaded.error);
        let loaded = loaded.config;
        assert_eq!(
            loaded.accounts.get("steve"),
            Some(&AccountConfig::Offline {
                username: "Steve".to_string()
            })
        );
        assert_eq!(loaded.download.mirror, MirrorPolicy::MirrorFirst);
        assert!(loaded.download.skip_music);
        assert_eq!(loaded.root_path("test").unwrap(), absolute("mc-root"));
        assert_eq!(
            loaded.minecraft_roots.get("test"),
            Some(&PathBuf::from("mc-root"))
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_broken_section_is_backed_up_and_other_sections_survive() {
        let dir = temp_dir("recovery-backup");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dmcl.json");
        let original = r#"{
            "launch": {"window_width": -1},
            "download": {"max_connections": 8}
        }"#;
        std::fs::write(&path, original).unwrap();

        let loaded = Config::load(Some(&path)).await;

        assert_eq!(loaded.config.launch.window_width, 854);
        assert_eq!(loaded.config.download.max_connections, 8);
        let error = loaded.error.as_ref().expect("应当有恢复警告");
        let backup = error
            .backup
            .as_ref()
            .expect("应当尝试备份")
            .as_ref()
            .expect("备份应当成功");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let reloaded: Config =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(reloaded.format, CONFIG_FORMAT);
        assert_eq!(reloaded.launch.window_width, 854);
        assert_eq!(reloaded.download.max_connections, 8);

        let loaded = Config::load(Some(&path)).await;
        assert!(loaded.error.is_none(), "{:?}", loaded.error);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn repaired_selection_is_also_backed_up() {
        let dir = temp_dir("selection-backup");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dmcl.json");
        let original = r#"{"format":1,"launch":{"account":"missing"}}"#;
        std::fs::write(&path, original).unwrap();

        let loaded = Config::load(Some(&path)).await;

        assert!(loaded.config.launch.account.is_none());
        let error = loaded.error.as_ref().expect("应当有修复警告");
        assert!(
            error
                .warnings
                .iter()
                .any(|warning| warning.key() == Some("launch.account"))
        );
        let backup = error
            .backup
            .as_ref()
            .expect("应当尝试备份")
            .as_ref()
            .expect("备份应当成功");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["format"], CONFIG_FORMAT);
        assert!(document["launch"]["account"].is_null());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn loading_a_compatible_file_does_not_create_a_backup() {
        let dir = temp_dir("no-backup");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dmcl.json");
        std::fs::write(&path, r#"{"format":1,"download":{"max_connections":8}}"#).unwrap();

        let loaded = Config::load(Some(&path)).await;

        assert!(loaded.error.is_none(), "{:?}", loaded.error);
        assert_eq!(loaded.config.download.max_connections, 8);
        let backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
            .collect();
        assert!(backups.is_empty(), "不应生成备份：{backups:?}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn load_sync_matches_load() {
        let dir = temp_dir("sync");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("dmcl.json");

        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), PathBuf::from("mc-root"));
        config.minecraft_root = "test".to_string();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();

        let loaded = Config::load_sync(Some(&path));
        assert!(loaded.error.is_none(), "{:?}", loaded.error);
        assert_eq!(
            loaded.config.root_path("test").unwrap(),
            absolute("mc-root")
        );

        let missing = Config::load_sync(Some(&dir.join("missing.json")));
        assert!(missing.error.is_none());
        assert!(missing.config.launch.account.is_none());
        assert_eq!(
            missing.config.default_root_name().unwrap(),
            OFFICIAL_ROOT_NAME
        );
        assert_eq!(
            missing.config.default_root_path().unwrap(),
            missing.config.root_path(OFFICIAL_ROOT_NAME).unwrap()
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn load_reports_problems_through_the_error_field() {
        let dir = temp_dir("bad");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("dmcl.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"format":1,"launch":{"window_width":-1}}"#).unwrap();

        let loaded = Config::load_sync(Some(&path));
        assert_eq!(loaded.config.launch.window_width, 854);
        let error = loaded.error.as_ref().expect("应当有警告");
        assert_eq!(error.path, path);
        assert!(error.backup.as_ref().is_some_and(Result::is_ok));
        assert_eq!(error.write_back, Some(Ok(())));
        assert_eq!(error.warnings.len(), 1);
        assert!(
            error.warnings[0]
                .key()
                .is_some_and(|key| key.contains("launch.window_width"))
        );
        assert!(error.warnings[0].reason.contains("invalid value"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_missing_format_is_reported_backed_up_and_written_back() {
        let dir = temp_dir("missing-format");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dmcl.json");
        let original = r#"{"download":{"max_connections":8}}"#;
        std::fs::write(&path, original).unwrap();

        let loaded = Config::load(Some(&path)).await;
        assert_eq!(loaded.config.download.max_connections, 8);
        let error = loaded.error.as_ref().expect("应当报告缺少格式版本");
        assert!(matches!(
            &error.warnings[0].action,
            ConfigWarningAction::Repaired { key, .. } if key == "format"
        ));
        let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let rewritten: Config =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rewritten.format, CONFIG_FORMAT);
        assert_eq!(rewritten.download.max_connections, 8);

        let reloaded = Config::load(Some(&path)).await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn unparseable_or_invalid_utf8_config_falls_back_to_default_and_writes_back() {
        let dir = temp_dir("default-writeback");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dmcl.json");

        for original in [b"{\"launch\":".to_vec(), vec![0xff, 0xfe, 0x00]] {
            std::fs::write(&path, &original).unwrap();
            let loaded = Config::load(Some(&path)).await;
            assert_eq!(
                loaded.config.launch.window_width,
                Config::default().launch.window_width
            );
            let error = loaded.error.as_ref().expect("应当报告无法解析");
            let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(std::fs::read(backup).unwrap(), original);
            assert_eq!(error.write_back, Some(Ok(())));
            let rewritten: Config =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(rewritten.format, CONFIG_FORMAT);

            let reloaded = Config::load(Some(&path)).await;
            assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_newer_format_is_reported_and_backed_up() {
        let dir = temp_dir("newer-format");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dmcl.json");
        let original = r#"{"format":2,"download":{"max_connections":8}}"#;
        std::fs::write(&path, original).unwrap();

        let loaded = Config::load(Some(&path)).await;

        assert_eq!(
            loaded.config.download.max_connections,
            Config::default().download.max_connections
        );
        let error = loaded.error.as_ref().expect("应当报告格式不兼容");
        assert!(error.warnings[0].reason.contains("格式版本"));
        let backup = error
            .backup
            .as_ref()
            .expect("应当尝试备份")
            .as_ref()
            .expect("备份应当成功");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let rewritten: Config =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rewritten.format, CONFIG_FORMAT);
        assert_eq!(
            rewritten.download.max_connections,
            Config::default().download.max_connections
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn backup_failure_keeps_the_original_and_skips_writeback() {
        let dir = temp_dir("backup-failure");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 文件名本身接近各平台的 255 字节上限，追加备份后缀后备份必然失败。
        let path = dir.join(format!("{}.json", "a".repeat(240)));
        let original = r#"{"format":1,"launch":{"window_width":-1}}"#;
        std::fs::write(&path, original).unwrap();

        let loaded = Config::load(Some(&path)).await;

        let error = loaded.error.as_ref().expect("应当有恢复警告");
        assert!(matches!(error.backup, Some(Err(_))), "{:?}", error.backup);
        assert!(error.write_back.is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn writeback_failure_is_reported_and_keeps_the_repaired_source() {
        let dir = temp_dir("writeback-failure");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dmcl.json");
        let original = r#"{"format":1,"launch":{"window_width":-1}}"#;
        std::fs::write(&path, original).unwrap();
        // 占住临时文件路径（dmcl.<pid>.json 是目录），让原子写回的临时文件写入失败。
        std::fs::create_dir_all(dir.join(format!("dmcl.{}.json", std::process::id()))).unwrap();

        let loaded = Config::load(Some(&path)).await;

        let error = loaded.error.as_ref().expect("应当有恢复警告");
        assert!(matches!(error.backup, Some(Ok(_))), "{:?}", error.backup);
        assert!(
            matches!(error.write_back, Some(Err(_))),
            "{:?}",
            error.write_back
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_options_follow_the_config() {
        let dir = temp_dir("install-options");
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config.download.max_connections = 8;
        config.download.skip_music = true;
        config.javas.insert(
            "jdk".to_string(),
            JavaConfig {
                path: PathBuf::from("/nonexistent/bin/java"),
                major: 17,
                arch: dmcl_mcmeta::os::Arch::X86_64,
            },
        );
        config.launch.java = JavaChoice::Named("jdk".to_string());

        let root = dir.join("mc");
        let install = config
            .install_options(config.download_source(), &root)
            .unwrap();
        assert_eq!(install.root_path, root);
        assert!(install.game.skip_music);
        assert_eq!(install.game.download.max_connections, 8);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod unix_permissions {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn save_restricts_the_directory_and_files_to_the_current_user() {
        let dir = temp_dir("permissions");
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = dir.join("dmcl");
        let path = config_dir.join("dmcl.json");
        let config = Config::default();

        config.save_to(&path).await.unwrap();
        assert_eq!(mode(&config_dir), 0o700);
        assert_eq!(mode(&path), 0o600);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
