//! `launch.*` 段、实例覆盖，以及启动 Options 转换。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use dmcl_game::{InstanceLock, VersionRef};
use dmcl_java::{JavaInstalledHook, JavaResolver};
use dmcl_launch::{
    GameIntegrity as LaunchGameIntegrity, GameLaunchOptions,
    JvmCompatibility as LaunchJvmCompatibility, LAUNCHER_NAME, LaunchChainOptions, MemoryOptions,
    ProcessOptions, ProcessPriority as LaunchPriority, QuickPlay as LaunchQuickPlay,
    WindowMode as LaunchWindowMode,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use super::{
    AccountConfig, Config, ConfigError, ConfigWarning, ConfigWarningAction, JavaChoice,
    JavaConfigs, account, instance::instance_config_path, java,
};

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
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LaunchConfig {
    /// 用哪一个 Java，或自动选择。
    pub java: JavaChoice,
    /// `accounts` 里的账户名；`null` 表示没有选择账户。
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
            custom_info: LAUNCHER_NAME.to_string(),
            additional_jvm: None,
            jvm_compatibility: JvmCompatibility::Complete,
            game_integrity: GameIntegrity::Complete,
            additional_game: String::new(),
        }
    }
}

/// 一次实例配置加载的结果。
#[derive(Debug, Clone)]
pub struct LoadedInstanceConfig {
    /// 已经与全局 `launch` 合并、并校验过账户 / Java 的结果。
    pub launch: LaunchConfig,
    /// 实例文件自身的解析 / 合并问题；文件不存在时为 `None`。
    pub error: Option<ConfigError>,
}

impl Config {
    /// 读取某个实例的 `dmcl.json`，并逐字段覆盖全局 `launch`。
    ///
    /// 文件不存在时直接使用全局 `launch`，**不创建文件**。`instance` 段属于实例元数据，
    /// 不参与启动配置，由 [`read_instance_category`](crate::config::read_instance_category)
    /// 单独读取。
    ///
    /// 发现需要恢复时，先取得该实例的 [`InstanceLock`]，把原文件备份成 `.dmcl/dmcl.json`
    /// 同目录的备份文件，再写回修复后的配置；无法字段级修复的问题（JSON 语法错误、顶层
    /// 不是对象、`format` 不兼容或读取失败）写回只含当前 `format` 的默认实例配置。备份
    /// 失败时不覆盖原文件。
    pub async fn load_instance(&self, root: &Path, version_name: &str) -> LoadedInstanceConfig {
        let reference = VersionRef::new(root.to_path_buf(), version_name.to_string());
        let _lock = InstanceLock::acquire(&reference).await;
        let path = instance_config_path(root, version_name);
        let text = match tokio::fs::read_to_string(&path).await {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return LoadedInstanceConfig {
                    launch: self.launch.clone(),
                    error: None,
                };
            }
            Err(err) => {
                let warnings = vec![ConfigWarning {
                    action: ConfigWarningAction::InstanceFallback,
                    reason: format!("无法读取实例配置：{err}"),
                }];
                let document = default_instance_document();
                let (backup, write_back) = persist_instance_recovery(&path, &document).await;
                return LoadedInstanceConfig {
                    launch: self.launch.clone(),
                    error: Some(ConfigError {
                        path,
                        backup,
                        write_back,
                        warnings,
                    }),
                };
            }
        };

        let mut loaded = self.parse_instance(&text, path.clone());
        let Some(error) = loaded.error.as_mut() else {
            return loaded;
        };
        let document = match repair_instance_document(&text, &error.warnings) {
            Some(document) => document,
            None => {
                loaded.launch = self.launch.clone();
                default_instance_document()
            }
        };
        let (backup, write_back) = persist_instance_recovery(&path, &document).await;
        error.backup = backup;
        error.write_back = write_back;
        loaded
    }

    /// [`Config::load_instance`] 的同步只读版本，给 GTK 同步展示用。
    ///
    /// 只在内存中解析和恢复，不备份、不写回；需要修复写回时走异步 [`Config::load_instance`]。
    pub fn load_instance_sync(&self, root: &Path, version_name: &str) -> LoadedInstanceConfig {
        let path = instance_config_path(root, version_name);
        match std::fs::read_to_string(&path) {
            Ok(text) => self.parse_instance(&text, path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => LoadedInstanceConfig {
                launch: self.launch.clone(),
                error: None,
            },
            Err(err) => self.instance_read_failure(path, format!("无法读取实例配置：{err}")),
        }
    }

    fn instance_read_failure(&self, path: PathBuf, reason: String) -> LoadedInstanceConfig {
        LoadedInstanceConfig {
            launch: self.launch.clone(),
            error: Some(ConfigError {
                path,
                backup: None,
                write_back: None,
                warnings: vec![ConfigWarning {
                    action: ConfigWarningAction::InstanceFallback,
                    reason,
                }],
            }),
        }
    }

    fn parse_instance(&self, text: &str, path: PathBuf) -> LoadedInstanceConfig {
        let mut warnings = Vec::new();
        let mut launch = self.launch.clone();

        let value: serde_json::Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(err) => {
                warnings.push(ConfigWarning {
                    action: ConfigWarningAction::InstanceFallback,
                    reason: format!("无法解析实例配置 JSON：{err}"),
                });
                return instance_result(launch, path, warnings);
            }
        };
        let serde_json::Value::Object(mut sections) = value else {
            warnings.push(ConfigWarning {
                action: ConfigWarningAction::InstanceFallback,
                reason: "实例配置的顶层不是 JSON 对象".to_string(),
            });
            return instance_result(launch, path, warnings);
        };

        match sections.remove("format") {
            Some(format) => {
                if let Err(reason) = super::validate_instance_format(Some(&format)) {
                    warnings.push(ConfigWarning {
                        action: ConfigWarningAction::InstanceFallback,
                        reason,
                    });
                    return instance_result(launch, path, warnings);
                }
            }
            None => warnings.push(ConfigWarning {
                action: ConfigWarningAction::Repaired {
                    key: "format".to_string(),
                    message: format!(
                        "缺少格式版本，已按当前格式版本 {} 处理",
                        super::INSTANCE_CONFIG_FORMAT
                    ),
                },
                reason: format!("当前实例配置格式版本为 {}", super::INSTANCE_CONFIG_FORMAT),
            }),
        }

        for (section, body) in sections {
            match section.as_str() {
                "launch" => {
                    let serde_json::Value::Object(entries) = body else {
                        warnings.push(ConfigWarning {
                            action: ConfigWarningAction::InstanceFallback,
                            reason: "实例配置的「launch」段不是 JSON 对象".to_string(),
                        });
                        continue;
                    };
                    launch = super::parse_struct_fields(
                        entries,
                        launch,
                        &mut warnings,
                        "launch",
                        "实例配置只认识全局 launch 的字段",
                        |key, value, reason| ConfigWarning {
                            action: ConfigWarningAction::FieldGlobal { key, value },
                            reason,
                        },
                    );
                }
                // 实例元数据（分类等）不参与启动配置，由 config::instance 读取。
                "instance" => {}
                _ => warnings.push(ConfigWarning {
                    action: ConfigWarningAction::SectionIgnored {
                        section: section.clone(),
                    },
                    reason: "实例配置只支持 launch / instance".to_string(),
                }),
            }
        }

        warnings.extend(self.validate_instance_choices(&mut launch));
        instance_result(launch, path, warnings)
    }

    /// 实例覆盖里的账户 / Java 选择项失效时回退到全局值。
    fn validate_instance_choices(&self, launch: &mut LaunchConfig) -> Vec<ConfigWarning> {
        let mut warnings = Vec::new();
        if let Some(name) = launch.account.clone()
            && !self.accounts.contains_key(&name)
        {
            launch.account = self.launch.account.clone();
            warnings.push(ConfigWarning {
                action: ConfigWarningAction::FieldGlobal {
                    key: "launch.account".to_string(),
                    value: serde_json::to_value(&launch.account).expect("账户选择总能序列化"),
                },
                reason: format!("账户「{name}」不存在"),
            });
        }
        if let JavaChoice::Named(name) = launch.java.clone()
            && !self.javas.contains_key(&name)
        {
            launch.java = self.launch.java.clone();
            warnings.push(ConfigWarning {
                action: ConfigWarningAction::FieldGlobal {
                    key: "launch.java".to_string(),
                    value: serde_json::to_value(&launch.java).expect("Java 选择总能序列化"),
                },
                reason: format!("Java「{name}」不存在"),
            });
        }
        warnings
    }

    /// 配置 + 版本 + Java 解析器 → 启动链 / 游戏参数 / 游戏目录 / 进程参数。
    pub fn launch_options(
        &self,
        launch: &LaunchConfig,
        version: VersionRef,
        java: Arc<dyn JavaResolver>,
        java_installed_hook: Option<Arc<dyn JavaInstalledHook>>,
    ) -> Result<(
        LaunchChainOptions,
        GameLaunchOptions,
        PathBuf,
        ProcessOptions,
    )> {
        let account_source = self.selected_account_source(launch)?;
        let game_dir = if launch.version_isolation {
            version.dir()
        } else {
            version.root.clone()
        };
        let process = ProcessOptions {
            working_dir: game_dir.clone(),
            priority: match launch.process_priority {
                ProcessPriority::Low => LaunchPriority::Low,
                ProcessPriority::Normal => LaunchPriority::Normal,
                ProcessPriority::High => LaunchPriority::High,
            },
            prefer_discrete_gpu: launch.prefer_discrete_gpu,
            log_path: None,
        };
        let chain = LaunchChainOptions {
            account_source,
            version,
            java,
            jvm_compatibility: match launch.jvm_compatibility {
                JvmCompatibility::Ignore => LaunchJvmCompatibility::Ignore,
                JvmCompatibility::Check => LaunchJvmCompatibility::Check,
                JvmCompatibility::Complete => LaunchJvmCompatibility::Complete {
                    hook: java_installed_hook,
                },
            },
            game_integrity: match launch.game_integrity {
                GameIntegrity::Ignore => LaunchGameIntegrity::Ignore,
                GameIntegrity::Check => LaunchGameIntegrity::Check,
                GameIntegrity::Complete => LaunchGameIntegrity::Complete,
            },
            memory: MemoryOptions {
                min: launch.min_memory,
                max: launch.max_memory,
            },
        };
        let game = GameLaunchOptions {
            window: if launch.fullscreen {
                LaunchWindowMode::Fullscreen
            } else {
                LaunchWindowMode::Windowed {
                    width: launch.window_width,
                    height: launch.window_height,
                }
            },
            quick_play: launch.quick_play.as_ref().and_then(|quick| {
                let value = quick.value.trim();
                if value.is_empty() {
                    return None;
                }
                Some(match quick.target {
                    QuickPlayTarget::Singleplayer => {
                        LaunchQuickPlay::Singleplayer(value.to_string())
                    }
                    QuickPlayTarget::Multiplayer => LaunchQuickPlay::Multiplayer(value.to_string()),
                    QuickPlayTarget::Realms => LaunchQuickPlay::Realms(value.to_string()),
                })
            }),
            client_id: String::new(),
            custom_info: launch.custom_info.clone(),
            additional_jvm: launch
                .additional_jvm
                .as_deref()
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_string)
                .collect(),
            additional_game: shell_words::split(&launch.additional_game)
                .map_err(|_| anyhow!("游戏参数引号不配对：{}", launch.additional_game))?,
        };
        Ok((chain, game, game_dir, process))
    }
}

/// 全局配置的账户 / Java 选择项回退。
pub(super) fn validate_launch_choices(
    launch: &mut LaunchConfig,
    accounts: &IndexMap<String, AccountConfig>,
    javas: &JavaConfigs,
) -> Vec<ConfigWarning> {
    let mut warnings = account::validate_selection(launch, accounts);
    warnings.extend(java::validate_selection(launch, javas));
    warnings
}

/// 无法字段级修复时写回的默认实例配置：只带当前 `format`，所有覆盖都回到全局值。
fn default_instance_document() -> serde_json::Map<String, serde_json::Value> {
    let mut document = serde_json::Map::new();
    document.insert(
        "format".to_string(),
        serde_json::Value::Number(super::INSTANCE_CONFIG_FORMAT.into()),
    );
    document
}

/// 根据解析警告构造修复后的实例文档；无法安全修复时返回 `None`，由调用方回退默认配置。
fn repair_instance_document(
    text: &str,
    warnings: &[ConfigWarning],
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let Ok(serde_json::Value::Object(mut document)) = serde_json::from_str(text) else {
        return None;
    };
    if super::validate_instance_format(document.get("format")).is_err() {
        return None;
    }
    if !remove_warned_parts(&mut document, warnings) {
        return None;
    }
    document.insert(
        "format".to_string(),
        serde_json::Value::Number(super::INSTANCE_CONFIG_FORMAT.into()),
    );
    Some(document)
}

/// 备份原实例配置并写回修复后的文档；备份失败时不覆盖原文件。
async fn persist_instance_recovery(
    path: &Path,
    document: &serde_json::Map<String, serde_json::Value>,
) -> super::RecoveryOutcome {
    let backup = Some(match super::backup_file(path).await {
        Ok(backup) => Ok(backup),
        Err(err) => Err(err.to_string()),
    });
    let write_back = if backup.as_ref().is_some_and(Result::is_ok) {
        Some(
            super::instance::write_instance_document(path, document)
                .await
                .map_err(|err| format!("{err:#}")),
        )
    } else {
        None
    };
    (backup, write_back)
}

/// 把警告对应的坏字段 / 未知项从实例文档里删掉；遇到不能按警告删除的情况返回 `false`。
fn remove_warned_parts(
    document: &mut serde_json::Map<String, serde_json::Value>,
    warnings: &[ConfigWarning],
) -> bool {
    let mut launch_fields = Vec::new();
    let mut remove_launch = false;
    let mut remove_sections = Vec::new();
    for warning in warnings {
        match &warning.action {
            ConfigWarningAction::SectionIgnored { section } => {
                remove_sections.push(section.clone())
            }
            ConfigWarningAction::FieldGlobal { key, .. }
            | ConfigWarningAction::FieldIgnored { key } => {
                let Some(field) = key.strip_prefix("launch.") else {
                    return false;
                };
                launch_fields.push(field.to_string());
            }
            ConfigWarningAction::Repaired { key, .. } if key == "format" => {}
            ConfigWarningAction::InstanceFallback => remove_launch = true,
            _ => return false,
        }
    }
    for section in remove_sections {
        document.remove(&section);
    }
    if remove_launch {
        document.remove("launch");
    } else if !launch_fields.is_empty() {
        let empty = match document.get_mut("launch") {
            Some(serde_json::Value::Object(launch)) => {
                for field in launch_fields {
                    launch.remove(&field);
                }
                launch.is_empty()
            }
            _ => false,
        };
        if empty {
            document.remove("launch");
        }
    }
    true
}

fn instance_result(
    launch: LaunchConfig,
    path: PathBuf,
    warnings: Vec<ConfigWarning>,
) -> LoadedInstanceConfig {
    let error = (!warnings.is_empty()).then_some(ConfigError {
        path,
        backup: None,
        write_back: None,
        warnings,
    });
    LoadedInstanceConfig { launch, error }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{JavaConfig, temp_dir};

    #[test]
    fn default_jvm_args_serialize_as_null() {
        let value = serde_json::to_value(LaunchConfig::default()).unwrap();
        assert!(value["additional_jvm"].is_null());
        assert_eq!(value["jvm_compatibility"], "complete");
        assert_eq!(value["game_integrity"], "complete");
        assert_eq!(value["prefer_discrete_gpu"], true);
    }

    #[tokio::test]
    async fn a_missing_instance_file_uses_the_global_launch() {
        let dir = temp_dir("instance-missing");
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), dir.join("mc"));
        config.minecraft_root = "test".to_string();
        config.launch.max_memory = Some(3000);

        let root = dir.join("mc");
        let loaded = config.load_instance(&root, "1.20.1").await;
        assert!(loaded.error.is_none());
        assert_eq!(loaded.launch.max_memory, Some(3000));
        assert!(!instance_config_path(&root, "1.20.1").exists());
    }

    #[tokio::test]
    async fn instance_section_does_not_become_a_launch_warning() {
        let dir = temp_dir("instance-metadata-section");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"format":1,"instance":{"category":"整合包"},"launch":{"max_memory":4096}}"#,
        )
        .unwrap();

        let loaded = config.load_instance(&root, "1.20.1").await;
        assert!(loaded.error.is_none(), "{:?}", loaded.error);
        assert_eq!(loaded.launch.max_memory, Some(4096));
        assert_eq!(
            crate::config::read_instance_category(&root, "1.20.1").await,
            Some("整合包".to_string())
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn instance_fields_override_only_what_they_mention() {
        let dir = temp_dir("instance-partial");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();
        config.launch.max_memory = Some(3000);
        config.launch.prefer_discrete_gpu = false;
        config.launch.additional_jvm = Some("-Dglobal=1".to_string());

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = serde_json::json!({
            "format": 1,
            "launch": {
                "max_memory": 4096,
                "account": null,
                "additional_jvm": null,
                "version_isolation": false,
                "prefer_discrete_gpu": true,
            }
        })
        .to_string();
        std::fs::write(&path, &text).unwrap();

        let loaded = config.load_instance(&root, "1.20.1").await;
        assert!(loaded.error.is_none(), "{:?}", loaded.error);
        assert_eq!(loaded.launch.max_memory, Some(4096));
        assert_eq!(loaded.launch.window_width, 854);
        assert_eq!(loaded.launch.account, None);
        // 显式 null 表示使用默认 JVM 参数，不能退回全局的自定义值。
        assert_eq!(loaded.launch.additional_jvm, None);
        assert!(!loaded.launch.version_isolation);
        assert!(loaded.launch.prefer_discrete_gpu);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

        let sync = config.load_instance_sync(&root, "1.20.1");
        assert_eq!(sync.launch.max_memory, Some(4096));
        assert_eq!(sync.launch.account, None);
        assert!(!sync.launch.version_isolation);
        assert!(sync.launch.prefer_discrete_gpu);
        assert!(sync.error.is_none());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn invalid_instance_fields_fall_back_to_the_global_values() {
        let dir = temp_dir("instance-invalid");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();
        config.launch.max_memory = Some(3000);
        config.launch.window_width = 1000;

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{
                "format": 1,
                "launch": {
                    "max_memory": -1,
                    "window_width": 1200,
                    "unknown": true
                },
                "download": {}
            }"#,
        )
        .unwrap();

        let original = std::fs::read_to_string(&path).unwrap();
        let loaded = config.load_instance(&root, "1.20.1").await;
        // 坏字段回到全局值，合法字段仍保留实例覆盖。
        assert_eq!(loaded.launch.max_memory, Some(3000));
        assert_eq!(loaded.launch.window_width, 1200);
        let error = loaded.error.as_ref().expect("应当有警告");
        assert!(error.warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("launch.max_memory"))
        }));
        assert!(error.warnings.iter().any(|warning| {
            warning
                .key()
                .is_some_and(|key| key.contains("launch.unknown"))
        }));
        assert!(
            error
                .warnings
                .iter()
                .any(|warning| warning.key().is_some_and(|key| key.contains("download")))
        );
        let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["launch"]["window_width"], 1200);
        assert!(document["launch"].get("max_memory").is_none());
        assert!(document["launch"].get("unknown").is_none());
        assert!(document.get("download").is_none());

        let reloaded = config.load_instance(&root, "1.20.1").await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
        assert_eq!(reloaded.launch.max_memory, Some(3000));
        assert_eq!(reloaded.launch.window_width, 1200);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn an_incompatible_instance_format_falls_back_to_the_global_launch() {
        let dir = temp_dir("instance-format");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();
        config.launch.max_memory = Some(3000);

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original =
            r#"{"format":2,"launch":{"max_memory":4096},"instance":{"category":"整合包"}}"#;
        std::fs::write(&path, original).unwrap();

        let loaded = config.load_instance(&root, "1.20.1").await;
        assert_eq!(loaded.launch.max_memory, Some(3000));
        let error = loaded.error.as_ref().expect("应当报告格式不兼容");
        assert!(error.warnings[0].reason.contains("格式版本"));
        let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["format"], crate::config::INSTANCE_CONFIG_FORMAT);
        assert!(document.get("launch").is_none());
        assert!(document.get("instance").is_none());
        assert_eq!(
            crate::config::read_instance_category(&root, "1.20.1").await,
            None
        );

        let reloaded = config.load_instance(&root, "1.20.1").await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
        assert_eq!(reloaded.launch.max_memory, Some(3000));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn invalid_instance_selections_fall_back_to_global_values() {
        let dir = temp_dir("instance-selection-global");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();
        config.accounts.insert(
            "global".to_string(),
            AccountConfig::Offline {
                username: "Steve".to_string(),
            },
        );
        config.launch.account = Some("global".to_string());
        config.javas.insert(
            "global-java".to_string(),
            JavaConfig {
                path: dir.join("java"),
                major: 17,
                arch: dmcl_mcmeta::os::Arch::X86_64,
            },
        );
        config.launch.java = JavaChoice::Named("global-java".to_string());

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"format":1,"launch":{"account":"missing","java":"missing","max_memory":4096}}"#,
        )
        .unwrap();

        let original =
            r#"{"format":1,"launch":{"account":"missing","java":"missing","max_memory":4096}}"#;
        let loaded = config.load_instance(&root, "1.20.1").await;
        assert_eq!(loaded.launch.account.as_deref(), Some("global"));
        assert_eq!(
            loaded.launch.java,
            JavaChoice::Named("global-java".to_string())
        );
        assert_eq!(loaded.launch.max_memory, Some(4096));
        let error = loaded.error.as_ref().expect("应当有警告");
        for key in ["launch.account", "launch.java"] {
            let warning = error
                .warnings
                .iter()
                .find(|warning| warning.key() == Some(key))
                .expect("应当报告选择项回退");
            assert!(matches!(
                warning.action,
                ConfigWarningAction::FieldGlobal { .. }
            ));
        }
        let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["launch"]["max_memory"], 4096);
        assert!(document["launch"].get("account").is_none());
        assert!(document["launch"].get("java").is_none());

        let reloaded = config.load_instance(&root, "1.20.1").await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
        assert_eq!(reloaded.launch.account.as_deref(), Some("global"));
        assert_eq!(
            reloaded.launch.java,
            JavaChoice::Named("global-java".to_string())
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn missing_instance_format_is_reported_and_repaired_with_backup() {
        let dir = temp_dir("instance-missing-format");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = r#"{"launch":{"max_memory":4096}}"#;
        std::fs::write(&path, original).unwrap();

        let loaded = config.load_instance(&root, "1.20.1").await;
        assert_eq!(loaded.launch.max_memory, Some(4096));
        let error = loaded.error.as_ref().expect("应当报告缺少格式版本");
        assert_eq!(error.warnings.len(), 1);
        assert!(matches!(
            &error.warnings[0].action,
            ConfigWarningAction::Repaired { key, .. } if key == "format"
        ));
        let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["format"], crate::config::INSTANCE_CONFIG_FORMAT);
        assert_eq!(document["launch"]["max_memory"], 4096);

        let reloaded = config.load_instance(&root, "1.20.1").await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn repair_backs_up_and_writes_a_clean_instance_config() {
        let dir = temp_dir("instance-repair");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();
        config.launch.max_memory = Some(3000);

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = r#"{"format":1,"instance":{"category":"整合包"},"launch":{"max_memory":-1,"window_width":1200,"unknown":true},"download":{}}"#;
        std::fs::write(&path, original).unwrap();

        let loaded = config.load_instance(&root, "1.20.1").await;
        let error = loaded.error.as_ref().expect("应当有修复警告");
        assert_eq!(error.warnings.len(), 3);
        let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));

        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["format"], crate::config::INSTANCE_CONFIG_FORMAT);
        assert_eq!(document["instance"]["category"], "整合包");
        assert_eq!(document["launch"]["window_width"], 1200);
        assert!(document["launch"].get("max_memory").is_none());
        assert!(document["launch"].get("unknown").is_none());
        assert!(document.get("download").is_none());
        assert_eq!(loaded.launch.max_memory, Some(3000));
        assert_eq!(loaded.launch.window_width, 1200);

        let reloaded = config.load_instance(&root, "1.20.1").await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
        assert_eq!(reloaded.launch.max_memory, Some(3000));
        assert_eq!(reloaded.launch.window_width, 1200);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn unparseable_or_future_instance_configs_fall_back_to_default_and_write_back() {
        let dir = temp_dir("instance-unrepairable");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();
        config.launch.max_memory = Some(3000);

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for original in [
            r#"{"format":2,"launch":{"max_memory":4096}}"#,
            r#"{"launch":{"max_memory":4096}"#,
        ] {
            std::fs::write(&path, original).unwrap();
            let loaded = config.load_instance(&root, "1.20.1").await;
            assert_eq!(loaded.launch.max_memory, Some(3000));
            let error = loaded.error.as_ref().expect("应当有恢复警告");
            let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
            assert_eq!(error.write_back, Some(Ok(())));
            let document: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(document["format"], crate::config::INSTANCE_CONFIG_FORMAT);
            assert!(document.get("launch").is_none());

            let reloaded = config.load_instance(&root, "1.20.1").await;
            assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn invalid_utf8_instance_config_is_backed_up_and_replaced_by_default() {
        let dir = temp_dir("instance-invalid-utf8");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = [0xff, 0xfe, 0x00];
        std::fs::write(&path, original).unwrap();

        let loaded = config.load_instance(&root, "1.20.1").await;
        let error = loaded.error.as_ref().expect("应当报告无法读取");
        assert!(matches!(
            error.warnings[0].action,
            ConfigWarningAction::InstanceFallback
        ));
        let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(std::fs::read(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["format"], crate::config::INSTANCE_CONFIG_FORMAT);

        let reloaded = config.load_instance(&root, "1.20.1").await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn load_backs_up_and_writes_back_instance_config() {
        let dir = temp_dir("instance-backup-write");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = r#"{"format":1,"launch":{"max_memory":-1}}"#;
        std::fs::write(&path, original).unwrap();

        let loaded = config.load_instance(&root, "1.20.1").await;
        let error = loaded.error.as_ref().expect("应当有恢复警告");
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
        assert_eq!(document["format"], crate::config::INSTANCE_CONFIG_FORMAT);
        assert!(document.get("launch").is_none());

        let sync = config.load_instance_sync(&root, "1.20.1");
        assert!(sync.error.is_none(), "{:?}", sync.error);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn instance_account_and_java_selections_are_validated_after_merging() {
        let dir = temp_dir("instance-selection");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");
        let mut config = Config::default();
        config
            .minecraft_roots
            .insert("test".to_string(), root.clone());
        config.minecraft_root = "test".to_string();

        let path = instance_config_path(&root, "1.20.1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            r#"{"format":1,"launch": {"account": "missing", "java": "missing"}}"#,
        )
        .unwrap();

        let loaded = config.load_instance(&root, "1.20.1").await;
        assert_eq!(loaded.launch.account, None);
        assert!(loaded.launch.java.is_auto());
        let error = loaded.error.as_ref().expect("应当有警告");
        assert_eq!(error.warnings.len(), 2);
        assert!(
            config
                .selected_account_source(&loaded.launch)
                .err()
                .expect("应当报错")
                .to_string()
                .contains("没有选择账户")
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn launch_options_follow_the_config() {
        let dir = temp_dir("launch-options");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");

        let mut config = Config::default();
        config.download.skip_music = true;
        config.accounts.insert(
            "steve".to_string(),
            AccountConfig::Offline {
                username: "Steve".to_string(),
            },
        );
        config.launch.account = Some("steve".to_string());
        config.launch.window_width = 1920;
        config.launch.window_height = 1080;
        config.launch.min_memory = Some(1024);
        config.launch.max_memory = Some(4096);
        config.launch.custom_info = "test".to_string();
        config.launch.additional_jvm = Some("-Da=1  -Db=2".to_string());
        config.launch.additional_game = "--foo \"bar baz\"".to_string();
        config.launch.quick_play = Some(QuickPlayConfig {
            target: QuickPlayTarget::Multiplayer,
            value: "example.org".to_string(),
        });
        config.launch.process_priority = ProcessPriority::High;
        config.launch.prefer_discrete_gpu = false;
        config.launch.jvm_compatibility = JvmCompatibility::Ignore;
        config.launch.game_integrity = GameIntegrity::Check;
        config.launch.version_isolation = false;
        config.javas.insert(
            "jdk".to_string(),
            JavaConfig {
                path: PathBuf::from("/nonexistent/bin/java"),
                major: 17,
                arch: dmcl_mcmeta::os::Arch::X86_64,
            },
        );
        config.launch.java = JavaChoice::Named("jdk".to_string());

        let (chain, game, game_dir, process) = config
            .launch_options(
                &config.launch,
                VersionRef::new(&root, "1.20.1"),
                Arc::new(dmcl_java::JavaOption {
                    path: PathBuf::from("/nonexistent/bin/java"),
                    major: 17,
                    arch: dmcl_mcmeta::os::Arch::X86_64,
                }),
                None,
            )
            .unwrap();
        assert_eq!(chain.version.root, root);
        assert_eq!(chain.version.name, "1.20.1");
        assert_eq!(
            game.window,
            LaunchWindowMode::Windowed {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(
            chain.memory,
            MemoryOptions {
                min: Some(1024),
                max: Some(4096)
            }
        );
        assert_eq!(game.custom_info, "test");
        assert!(game.additional_jvm.contains(&"-Da=1".to_string()));
        assert!(game.additional_jvm.contains(&"-Db=2".to_string()));
        assert_eq!(game.additional_game, vec!["--foo", "bar baz"]);
        assert_eq!(
            game.quick_play,
            Some(LaunchQuickPlay::Multiplayer("example.org".to_string()))
        );
        assert_eq!(process.priority, LaunchPriority::High);
        assert!(!process.prefer_discrete_gpu);
        assert!(matches!(
            chain.jvm_compatibility,
            LaunchJvmCompatibility::Ignore
        ));
        assert_eq!(chain.game_integrity, LaunchGameIntegrity::Check);
        assert_eq!(game_dir, root);
        assert_eq!(process.working_dir, root);
        assert_eq!(chain.account_source.name(), "Steve");

        config.launch.fullscreen = true;
        let (_, game, _, _) = config
            .launch_options(
                &config.launch,
                VersionRef::new(&root, "1.20.1"),
                Arc::new(dmcl_java::JavaOption {
                    path: PathBuf::from("/nonexistent/bin/java"),
                    major: 17,
                    arch: dmcl_mcmeta::os::Arch::X86_64,
                }),
                None,
            )
            .unwrap();
        assert_eq!(game.window, LaunchWindowMode::Fullscreen);

        config.launch.version_isolation = true;
        let (_, _, game_dir, process) = config
            .launch_options(
                &config.launch,
                VersionRef::new(&root, "1.20.1"),
                Arc::new(dmcl_java::JavaOption {
                    path: PathBuf::from("/nonexistent/bin/java"),
                    major: 17,
                    arch: dmcl_mcmeta::os::Arch::X86_64,
                }),
                None,
            )
            .unwrap();
        assert_eq!(game_dir, root.join("versions").join("1.20.1"));
        assert_eq!(process.working_dir, game_dir);

        config.launch.additional_game = "--foo \"bar".to_string();
        let error = config
            .launch_options(
                &config.launch,
                VersionRef::new(&root, "1.20.1"),
                Arc::new(dmcl_java::JavaOption {
                    path: PathBuf::from("/nonexistent/bin/java"),
                    major: 17,
                    arch: dmcl_mcmeta::os::Arch::X86_64,
                }),
                None,
            )
            .unwrap_err();
        assert!(error.to_string().contains("引号不配对"), "{error}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    struct NoopHook;

    #[async_trait::async_trait]
    impl dmcl_java::JavaInstalledHook for NoopHook {
        async fn on_installed(&self, _details: &dmcl_java::JavaDetails) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn only_complete_jvm_compatibility_keeps_the_install_hook() {
        let dir = temp_dir("launch-jvm-hook");
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("mc");

        let mut config = Config::default();
        config.accounts.insert(
            "steve".to_string(),
            AccountConfig::Offline {
                username: "Steve".to_string(),
            },
        );
        config.launch.account = Some("steve".to_string());
        let hook: Arc<dyn dmcl_java::JavaInstalledHook> = Arc::new(NoopHook);

        config.launch.jvm_compatibility = JvmCompatibility::Complete;
        let (chain, _, _, _) = config
            .launch_options(
                &config.launch,
                VersionRef::new(&root, "1.20.1"),
                Arc::new(dmcl_java::JavaOption {
                    path: PathBuf::from("/nonexistent/bin/java"),
                    major: 17,
                    arch: dmcl_mcmeta::os::Arch::X86_64,
                }),
                Some(hook.clone()),
            )
            .unwrap();
        assert!(chain.jvm_compatibility.allows_auto_install());
        assert!(chain.jvm_compatibility.installed_hook().is_some());

        for compatibility in [JvmCompatibility::Ignore, JvmCompatibility::Check] {
            config.launch.jvm_compatibility = compatibility;
            let (chain, _, _, _) = config
                .launch_options(
                    &config.launch,
                    VersionRef::new(&root, "1.20.1"),
                    Arc::new(dmcl_java::JavaOption {
                        path: PathBuf::from("/nonexistent/bin/java"),
                        major: 17,
                        arch: dmcl_mcmeta::os::Arch::X86_64,
                    }),
                    Some(hook.clone()),
                )
                .unwrap();
            assert!(!chain.jvm_compatibility.allows_auto_install());
            assert!(chain.jvm_compatibility.installed_hook().is_none());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
