//! 实例 `.dmcl/dmcl.json` 的读写、格式校验、分类与 `launch` 覆盖层。

use std::path::{Path, PathBuf};

use dmcl_mcmeta::layout::version_dir;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use dmcl_game::InstanceLock;
use serde_json::{Map, Value};

use crate::io::file::backup_file;
use crate::model::instance::{
    InstanceIcon, InstanceMetadata, is_valid_icon_value, normalize_category,
};
use crate::model::java::{JavaChoice, normalize_java_path, same_java_path};
use crate::model::launch::{LaunchConfig, LaunchOverrides};
use crate::model::{Config, INSTANCE_CONFIG_FORMAT};
use crate::warning::{ConfigError, ConfigWarning, WarningAction};

use super::recovery::parse_launch_overrides;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 一次实例配置加载的结果。
#[derive(Debug, Clone)]
pub struct LoadedInstanceConfig {
    /// 已经与全局 `launch` 合并、并校验过账户 / Java 的结果。
    pub launch: LaunchConfig,
    /// 实例文件自身的解析 / 合并问题；文件不存在时为 `None`。
    pub error: Option<ConfigError>,
}

/// 实例配置文件路径：`<root>/versions/<version_name>/.dmcl/dmcl.json`。
pub fn instance_config_path(root: &Path, version_name: &str) -> PathBuf {
    dmcl_mcmeta::layout::version_dir(root, version_name)
        .join(".dmcl")
        .join("dmcl.json")
}

/// 异步读取一个实例的分类与图标；文件不存在、无法解析或格式不兼容时视为缺省。
pub async fn read_instance_metadata(root: &Path, version_name: &str) -> InstanceMetadata {
    let text = match tokio::fs::read_to_string(instance_config_path(root, version_name)).await {
        Ok(text) => text,
        Err(_) => return InstanceMetadata::default(),
    };
    let logo = version_dir(root, version_name).join("logo.png");
    let has_logo = tokio::fs::metadata(&logo)
        .await
        .is_ok_and(|metadata| metadata.is_file());
    metadata_from_text(&text, has_logo)
}

/// 从整份实例配置文本里取实例元数据。
///
/// 只读取实例元数据，不校验 `launch`：启动配置的问题由启动流程统一报告，主页列表不因为
/// 一个坏字段就把整个分类 / 图标信息当作启动错误。
fn metadata_from_text(text: &str, has_logo: bool) -> InstanceMetadata {
    let Ok(Value::Object(document)) = serde_json::from_str::<Value>(text) else {
        return InstanceMetadata::default();
    };
    if validate_instance_format(document.get("format")).is_err() {
        return InstanceMetadata::default();
    }
    metadata_from_document(&document, has_logo)
}

/// 解析元数据；旧实例没有 `instance.icon` 时，把已有的 `logo.png` 当作自定义图标。
fn metadata_from_document(document: &Map<String, Value>, has_logo: bool) -> InstanceMetadata {
    let mut metadata = InstanceMetadata::from_document(document);
    let has_icon_field = document
        .get("instance")
        .and_then(Value::as_object)
        .is_some_and(|instance| instance.contains_key("icon"));
    if !has_icon_field && has_logo && metadata.icon.is_none() {
        metadata.icon = Some(InstanceIcon::Custom);
    }
    metadata
}

/// 校验实例配置的 `format`：缺省按当前版本处理（解析实例会额外发出修复警告），
/// 非当前版本都拒绝。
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

fn check_format(format: Option<&Value>, path: &Path) -> Result<()> {
    let Some(format) = format else {
        bail!(
            "实例配置缺少「format」字段，请先修复配置：{}",
            path.display()
        );
    };
    validate_instance_format(Some(format)).map_err(|reason| anyhow!("{reason}：{}", path.display()))
}

/// 更新实例 `.dmcl/dmcl.json` 里 `instance` 段的元数据（分类与图标）。
///
/// `update` 在已有元数据上修改；分类为 `None` 时删除 `instance.category`，图标为 `None`
/// 时写入 `null` 表示自动，`instance` 段空了就整段删除；其它字段和配置段原样保留。元数据
/// 没有变化时不写盘。调用方必须持有该实例的 [`InstanceLock`]，与修复和其它实例写盘串行化。
pub async fn update_instance_metadata(
    root: &Path,
    version_name: &str,
    _lock: &InstanceLock,
    update: impl FnOnce(&mut InstanceMetadata) + Send,
) -> Result<()> {
    let logo = version_dir(root, version_name).join("logo.png");
    let has_logo = tokio::fs::metadata(&logo)
        .await
        .is_ok_and(|metadata| metadata.is_file());
    edit_instance_document(root, version_name, move |path, document| {
        let has_icon_field = document
            .get("instance")
            .and_then(Value::as_object)
            .is_some_and(|instance| instance.contains_key("icon"));
        let previous = metadata_from_document(document, has_logo);
        let mut metadata = previous.clone();
        update(&mut metadata);
        metadata.category = normalize_category(metadata.category);
        let category_changed = metadata.category != previous.category;
        let icon_changed = metadata.icon != previous.icon
            || (metadata.icon == Some(InstanceIcon::Custom) && !has_icon_field);
        if !category_changed && !icon_changed {
            return Ok(false);
        }

        let instance = document
            .entry("instance".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(instance) = instance.as_object_mut() else {
            bail!("实例配置的「instance」不是 JSON 对象：{}", path.display());
        };
        if category_changed {
            match metadata.category {
                Some(category) => {
                    instance.insert("category".to_string(), Value::String(category));
                }
                None => {
                    instance.remove("category");
                }
            }
        }
        if icon_changed {
            let value = match metadata.icon {
                Some(icon) => serde_json::to_value(icon)?,
                None => Value::Null,
            };
            instance.insert("icon".to_string(), value);
        }
        if instance.is_empty() {
            document.remove("instance");
        }
        Ok(true)
    })
    .await
}

/// 按字段名修改实例 `.dmcl/dmcl.json` 的 `launch` 覆盖层。
///
/// `set` 里的字段写入、`remove` 里的字段删除，其它 `launch` 字段和整份文档的其它段原样
/// 保留；`launch` 变空时删掉整个段。字段名由调用方（GUI）决定。调用方必须持有该实例的
/// [`InstanceLock`]。
pub async fn write_instance_launch(
    root: &Path,
    version_name: &str,
    set: Map<String, Value>,
    remove: &[&str],
    _lock: &InstanceLock,
) -> Result<()> {
    if set.is_empty() && remove.is_empty() {
        return Ok(());
    }

    edit_instance_document(root, version_name, move |path, document| {
        if document.get("launch").is_none() {
            if set.is_empty() {
                return Ok(false);
            }
            document.insert("launch".to_string(), Value::Object(Map::new()));
        }

        let empty = {
            let Some(launch) = document.get_mut("launch").and_then(Value::as_object_mut) else {
                bail!("实例配置的「launch」不是 JSON 对象：{}", path.display());
            };
            for key in remove {
                launch.remove(*key);
            }
            for (key, value) in set {
                launch.insert(key, value);
            }
            launch.is_empty()
        };
        if empty {
            document.remove("launch");
        }
        Ok(true)
    })
    .await
}

/// 原子写回实例文档；调用方必须持有该实例的 [`InstanceLock`]。
pub(super) async fn write_instance_document(
    path: &Path,
    document: &Map<String, Value>,
) -> Result<()> {
    let text = format!("{}\n", serde_json::to_string_pretty(document)?);
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_file_name(format!(".dmcl-{}-{sequence}.json.tmp", std::process::id()));
    let result = async {
        tokio::fs::write(&temp, text).await?;
        tokio::fs::rename(&temp, path).await
    }
    .await;
    if let Err(err) = result {
        let _ = tokio::fs::remove_file(&temp).await;
        return Err(err).with_context(|| format!("无法写入实例配置 {}", path.display()));
    }
    Ok(())
}

/// 读取、修改并原子写回实例配置；`edit` 返回 `false` 表示没有变化，不写盘。
async fn edit_instance_document(
    root: &Path,
    version_name: &str,
    edit: impl FnOnce(&Path, &mut Map<String, Value>) -> Result<bool>,
) -> Result<()> {
    let path = instance_config_path(root, version_name);
    let value = match tokio::fs::read_to_string(&path).await {
        Ok(text) => Some(
            serde_json::from_str::<Value>(&text)
                .with_context(|| format!("无法解析实例配置 {}", path.display()))?,
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(err).with_context(|| format!("无法读取实例配置 {}", path.display()));
        }
    };
    let mut document = match value {
        Some(Value::Object(document)) => {
            check_format(document.get("format"), &path)?;
            document
        }
        Some(_) => bail!("实例配置的顶层不是 JSON 对象：{}", path.display()),
        None => Map::new(),
    };
    if !edit(&path, &mut document)? {
        return Ok(());
    }
    document.insert(
        "format".to_string(),
        Value::Number(INSTANCE_CONFIG_FORMAT.into()),
    );

    // 不能替用户重建实例目录；`.dmcl` 属于 dmcl 自己的数据目录，可以按需创建。
    let config_dir = path.parent().context("实例配置路径没有父目录")?;
    let instance_dir = config_dir.parent().context("实例配置路径没有实例目录")?;
    if !tokio::fs::metadata(instance_dir)
        .await
        .is_ok_and(|metadata| metadata.is_dir())
    {
        bail!("实例目录不存在：{}", instance_dir.display());
    }
    tokio::fs::create_dir_all(config_dir)
        .await
        .with_context(|| format!("无法创建 {}", config_dir.display()))?;

    write_instance_document(&path, &document).await
}

fn default_instance_document() -> Map<String, Value> {
    let mut document = Map::new();
    document.insert(
        "format".to_string(),
        Value::Number(INSTANCE_CONFIG_FORMAT.into()),
    );
    document
}

/// 整合包实例（存在 `.dmcl/modpack.json`）始终启用版本隔离，忽略全局配置与实例覆盖。
fn force_modpack_isolation(launch: &mut LaunchConfig, root: &Path, version_name: &str) {
    if dmcl_modpack::is_modpack_instance(root, version_name) {
        launch.version_isolation = true;
    }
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

/// 备份原实例配置并写回修复后的文档；备份失败时不覆盖原文件。
async fn persist_instance_recovery(
    path: &Path,
    document: &Map<String, Value>,
) -> super::RecoveryOutcome {
    let backup = Some(match backup_file(path).await {
        Ok(backup) => Ok(backup),
        Err(err) => Err(err.to_string()),
    });
    let write_back = if backup.as_ref().is_some_and(Result::is_ok) {
        Some(
            write_instance_document(path, document)
                .await
                .map_err(|err| format!("{err:#}")),
        )
    } else {
        None
    };
    (backup, write_back)
}

/// 根据解析警告构造修复后的实例文档；无法安全修复时返回 `None`，由调用方回退默认配置。
fn repair_instance_document(text: &str, warnings: &[ConfigWarning]) -> Option<Map<String, Value>> {
    let Ok(Value::Object(mut document)) = serde_json::from_str(text) else {
        return None;
    };
    if validate_instance_format(document.get("format")).is_err() {
        return None;
    }
    if !remove_warned_parts(&mut document, warnings) {
        return None;
    }
    document.insert(
        "format".to_string(),
        Value::Number(INSTANCE_CONFIG_FORMAT.into()),
    );
    Some(document)
}

/// 把警告对应的坏字段 / 未知项从实例文档里删掉；遇到不能按警告删除的情况返回 `false`。
fn remove_warned_parts(document: &mut Map<String, Value>, warnings: &[ConfigWarning]) -> bool {
    let mut launch_fields = Vec::new();
    let mut remove_launch = false;
    let mut instance_fields = Vec::new();
    let mut remove_sections = Vec::new();
    for warning in warnings {
        let Some(path) = warning.path.as_deref() else {
            // 整份实例配置回退全局值：交给调用方写默认实例配置。
            return false;
        };
        match warning.action {
            WarningAction::Repaired if path == "format" => {}
            WarningAction::FallbackGlobal => {
                if path == "launch" {
                    remove_launch = true;
                } else if let Some(field) = path.strip_prefix("launch.") {
                    launch_fields.push(field.to_string());
                } else {
                    return false;
                }
            }
            WarningAction::Ignored => {
                if let Some(field) = path.strip_prefix("launch.") {
                    launch_fields.push(field.to_string());
                } else if let Some(field) = path.strip_prefix("instance.") {
                    instance_fields.push(field.to_string());
                } else if path == "format" {
                    return false;
                } else {
                    remove_sections.push(path.to_string());
                }
            }
            WarningAction::Repaired | WarningAction::Defaulted => return false,
        }
    }
    for section in remove_sections {
        document.remove(&section);
    }
    if remove_launch {
        document.remove("launch");
    } else if !launch_fields.is_empty() {
        let empty = match document.get_mut("launch") {
            Some(Value::Object(launch)) => {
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
    if !instance_fields.is_empty() {
        let empty = match document.get_mut("instance") {
            Some(Value::Object(instance)) => {
                for field in instance_fields {
                    instance.remove(&field);
                }
                instance.is_empty()
            }
            _ => false,
        };
        if empty {
            document.remove("instance");
        }
    }
    true
}

impl Config {
    /// 读取某个实例的 `dmcl.json`，并逐字段覆盖全局 `launch`。
    ///
    /// 文件不存在时直接使用全局 `launch`，**不创建文件**。`instance` 段属于实例元数据，
    /// 不参与启动配置，由 [`read_instance_metadata`] 单独读取。
    ///
    /// 发现需要恢复时，先取得该实例的 [`InstanceLock`]，把原文件备份成同目录的备份文件，
    /// 再写回修复后的配置；无法字段级修复的问题（JSON 语法错误、顶层不是对象、`format`
    /// 不兼容或读取失败）写回只含当前 `format` 的默认实例配置。备份失败时不覆盖原文件。
    pub async fn load_instance(&self, root: &Path, version_name: &str) -> LoadedInstanceConfig {
        let mut loaded = self.load_instance_raw(root, version_name).await;
        force_modpack_isolation(&mut loaded.launch, root, version_name);
        loaded
    }

    async fn load_instance_raw(&self, root: &Path, version_name: &str) -> LoadedInstanceConfig {
        let reference = dmcl_game::VersionRef::new(root.to_path_buf(), version_name.to_string());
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
                let warnings = vec![ConfigWarning::whole_fallback_global(format!(
                    "无法读取实例配置：{err}"
                ))];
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
        let mut loaded = self.load_instance_sync_raw(root, version_name);
        force_modpack_isolation(&mut loaded.launch, root, version_name);
        loaded
    }

    fn load_instance_sync_raw(&self, root: &Path, version_name: &str) -> LoadedInstanceConfig {
        let path = instance_config_path(root, version_name);
        match std::fs::read_to_string(&path) {
            Ok(text) => self.parse_instance(&text, path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => LoadedInstanceConfig {
                launch: self.launch.clone(),
                error: None,
            },
            Err(err) => LoadedInstanceConfig {
                launch: self.launch.clone(),
                error: Some(ConfigError {
                    path,
                    backup: None,
                    write_back: None,
                    warnings: vec![ConfigWarning::whole_fallback_global(format!(
                        "无法读取实例配置：{err}"
                    ))],
                }),
            },
        }
    }

    fn parse_instance(&self, text: &str, path: PathBuf) -> LoadedInstanceConfig {
        let mut warnings = Vec::new();
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(err) => {
                warnings.push(ConfigWarning::whole_fallback_global(format!(
                    "无法解析实例配置 JSON：{err}"
                )));
                return instance_result(self.launch.clone(), path, warnings);
            }
        };
        let Value::Object(mut sections) = value else {
            warnings.push(ConfigWarning::whole_fallback_global(
                "实例配置的顶层不是 JSON 对象".to_string(),
            ));
            return instance_result(self.launch.clone(), path, warnings);
        };

        match sections.remove("format") {
            Some(format) => {
                if let Err(reason) = validate_instance_format(Some(&format)) {
                    warnings.push(ConfigWarning::whole_fallback_global(reason));
                    return instance_result(self.launch.clone(), path, warnings);
                }
            }
            None => warnings.push(ConfigWarning::repaired(
                "format",
                format!("缺少格式版本，已按当前格式版本 {INSTANCE_CONFIG_FORMAT} 处理"),
            )),
        }

        let mut overrides = LaunchOverrides::default();
        for (section, body) in sections {
            match section.as_str() {
                "launch" => match body {
                    Value::Object(entries) => {
                        overrides = parse_launch_overrides(entries, &mut warnings);
                    }
                    _ => warnings.push(ConfigWarning::fallback_global(
                        Some("launch"),
                        "实例配置的「launch」段不是 JSON 对象".to_string(),
                    )),
                },
                // 实例元数据（分类、图标等）不参与启动配置，但坏掉的段 / 字段可以安全修复。
                "instance" => match body {
                    Value::Object(instance) => {
                        if let Some(category) = instance.get("category")
                            && !category.is_string()
                        {
                            warnings.push(ConfigWarning::ignored(
                                "instance.category",
                                "实例分类不是字符串",
                            ));
                        }
                        if let Some(icon) = instance.get("icon")
                            && !is_valid_icon_value(icon)
                        {
                            warnings.push(ConfigWarning::ignored(
                                "instance.icon",
                                "实例图标不是可识别的值",
                            ));
                        }
                    }
                    _ => warnings.push(ConfigWarning::ignored(
                        "instance",
                        "实例配置的「instance」段不是 JSON 对象",
                    )),
                },
                _ => warnings.push(ConfigWarning::ignored(
                    section,
                    "实例配置只支持 launch / instance",
                )),
            }
        }

        let mut launch = overrides.apply(&self.launch);
        warnings.extend(self.validate_instance_choices(&mut launch));
        instance_result(launch, path, warnings)
    }

    /// 实例覆盖里的账户 / Java 选择项失效时回退到全局值。
    fn validate_instance_choices(&self, launch: &mut LaunchConfig) -> Vec<ConfigWarning> {
        let mut warnings = Vec::new();
        if let Some(uuid) = launch.account.clone()
            && self.account(&uuid).is_none()
        {
            launch.account = self.launch.account.clone();
            warnings.push(ConfigWarning::fallback_global(
                Some("launch.account"),
                format!("账户不存在：{uuid}"),
            ));
        }
        if let JavaChoice::Selected(path) = &launch.java {
            let normalized = normalize_java_path(path);
            if let Some(java) = self
                .java
                .installations
                .iter()
                .find(|java| java.path == normalized || same_java_path(&java.path, &normalized))
            {
                launch.java = JavaChoice::Selected(java.path.clone());
            } else {
                let missing = path.display().to_string();
                launch.java = self.launch.java.clone();
                warnings.push(ConfigWarning::fallback_global(
                    Some("launch.java"),
                    format!("Java 不存在：{missing}"),
                ));
            }
        }
        warnings
    }
}
