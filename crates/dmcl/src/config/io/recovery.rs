//! 严格解析与逐字段 / 逐条目恢复。

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::config::model::account::AccountConfig;
use crate::config::model::java::{JavaChoice, JavaConfig, JavaInstallation};
use crate::config::model::launch::{LAUNCH_OVERRIDE_FIELDS, LaunchOverrides};
use crate::config::model::minecraft::{MinecraftConfig, MinecraftRoot};
use crate::config::model::{CONFIG_FORMAT, Config};
use crate::config::warning::ConfigWarning;

/// 解析配置文本，返回解析结果与所有恢复警告。
pub(super) fn parse_config(text: &str) -> (Config, Vec<ConfigWarning>) {
    let mut warnings = Vec::new();
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(err) => {
            warnings.push(ConfigWarning::whole_defaulted(format!(
                "无法解析 JSON：{err}"
            )));
            return (Config::default(), warnings);
        }
    };
    let Value::Object(mut sections) = value else {
        warnings.push(ConfigWarning::whole_defaulted(
            "配置文件的顶层不是 JSON 对象".to_string(),
        ));
        return (Config::default(), warnings);
    };

    let format = match sections.remove("format") {
        None => {
            warnings.push(ConfigWarning::repaired(
                "format",
                format!("缺少格式版本，已按当前格式版本 {CONFIG_FORMAT} 处理"),
            ));
            Some(CONFIG_FORMAT)
        }
        Some(Value::Number(number)) => number.as_u64(),
        Some(_) => None,
    };
    let Some(format) = format else {
        warnings.push(ConfigWarning::whole_defaulted(
            "配置项「format」不合法".to_string(),
        ));
        return (Config::default(), warnings);
    };
    if format != CONFIG_FORMAT {
        let reason = if format > CONFIG_FORMAT {
            format!("配置格式版本 {format} 高于当前支持的 {CONFIG_FORMAT}，可能由更新版本写入")
        } else {
            format!("配置格式版本 {format} 已不再支持（当前为 {CONFIG_FORMAT}）")
        };
        warnings.push(ConfigWarning::whole_defaulted(reason));
        return (Config::default(), warnings);
    }

    let mut config = Config::default();
    for (section, body) in sections {
        match section.as_str() {
            "launcher" => {
                config.launcher =
                    parse_struct_section("launcher", body, config.launcher, &mut warnings);
            }
            "minecraft" => {
                config.minecraft = parse_minecraft_section(body, config.minecraft, &mut warnings);
            }
            "java" => {
                config.java = parse_java_section(body, config.java, &mut warnings);
            }
            "accounts" => {
                config.accounts = parse_accounts(body, config.accounts, &mut warnings);
            }
            "launch" => {
                config.launch = parse_struct_section("launch", body, config.launch, &mut warnings);
            }
            "download" => {
                config.download =
                    parse_struct_section("download", body, config.download, &mut warnings);
            }
            "gtk4" => {
                config.gtk4 = parse_struct_section("gtk4", body, config.gtk4, &mut warnings);
            }
            _ => warnings.push(ConfigWarning::ignored(section, "未知配置段")),
        }
    }

    warnings.extend(config.validate());
    (config, warnings)
}

/// 解析结构体配置段：逐字段严格校验，坏字段只回退该字段，未知字段忽略并警告。
fn parse_struct_section<T>(
    section: &str,
    body: Value,
    fallback: T,
    warnings: &mut Vec<ConfigWarning>,
) -> T
where
    T: DeserializeOwned + Serialize,
{
    let Value::Object(entries) = body else {
        warnings.push(ConfigWarning::defaulted(
            Some(section),
            "该段不是 JSON 对象",
        ));
        return fallback;
    };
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
        let path = format!("{section}.{field}");
        if !current.contains_key(field.as_str()) {
            warnings.push(ConfigWarning::ignored(path, "未知配置项"));
            continue;
        }
        let mut candidate = current.clone();
        candidate.insert(field, raw);
        match serde_json::from_value::<T>(Value::Object(candidate)) {
            Ok(value) => match serde_json::to_value(value) {
                Ok(Value::Object(object)) => current = object,
                _ => warnings.push(ConfigWarning::defaulted(
                    Some(path),
                    "无法写回配置项".to_string(),
                )),
            },
            Err(err) => warnings.push(ConfigWarning::defaulted(Some(path), err.to_string())),
        }
    }

    serde_json::from_value::<T>(Value::Object(current)).expect("逐字段恢复后的配置应当可以反序列化")
}

/// 解析 `minecraft` 段：根目录数组逐项丢弃坏条目。
fn parse_minecraft_section(
    body: Value,
    fallback: MinecraftConfig,
    warnings: &mut Vec<ConfigWarning>,
) -> MinecraftConfig {
    let Value::Object(entries) = body else {
        warnings.push(ConfigWarning::defaulted(
            Some("minecraft"),
            "该段不是 JSON 对象",
        ));
        return fallback;
    };
    let Ok(Value::Object(mut current)) = serde_json::to_value(&fallback) else {
        return fallback;
    };
    for (field, raw) in entries {
        match field.as_str() {
            "roots" => {
                if let Value::Array(items) = raw {
                    let mut roots = Vec::new();
                    for (index, item) in items.into_iter().enumerate() {
                        match serde_json::from_value::<MinecraftRoot>(item) {
                            Ok(root) => roots.push(root),
                            Err(err) => warnings.push(ConfigWarning::ignored(
                                format!("minecraft.roots[{index}]"),
                                err.to_string(),
                            )),
                        }
                    }
                    current.insert(
                        "roots".to_string(),
                        serde_json::to_value(roots).expect("根目录列表总能序列化"),
                    );
                } else {
                    warnings.push(ConfigWarning::defaulted(
                        Some("minecraft.roots"),
                        "该配置项不是 JSON 数组",
                    ));
                }
            }
            _ => warnings.push(ConfigWarning::ignored(
                format!("minecraft.{field}"),
                "未知配置项",
            )),
        }
    }
    serde_json::from_value(Value::Object(current))
        .expect("逐项恢复后的 minecraft 段应当可以反序列化")
}

/// 解析 `java` 段：安装列表逐项丢弃坏条目，安装器选择单独回退。
fn parse_java_section(
    body: Value,
    fallback: JavaConfig,
    warnings: &mut Vec<ConfigWarning>,
) -> JavaConfig {
    let Value::Object(entries) = body else {
        warnings.push(ConfigWarning::defaulted(Some("java"), "该段不是 JSON 对象"));
        return fallback;
    };
    let Ok(Value::Object(mut current)) = serde_json::to_value(&fallback) else {
        return fallback;
    };
    for (field, raw) in entries {
        match field.as_str() {
            "installations" => {
                if let Value::Array(items) = raw {
                    let mut installations = Vec::new();
                    for (index, item) in items.into_iter().enumerate() {
                        match serde_json::from_value::<JavaInstallation>(item) {
                            Ok(java) => installations.push(java),
                            Err(err) => warnings.push(ConfigWarning::ignored(
                                format!("java.installations[{index}]"),
                                err.to_string(),
                            )),
                        }
                    }
                    current.insert(
                        "installations".to_string(),
                        serde_json::to_value(installations).expect("Java 安装列表总能序列化"),
                    );
                } else {
                    warnings.push(ConfigWarning::defaulted(
                        Some("java.installations"),
                        "该配置项不是 JSON 数组",
                    ));
                }
            }
            "installer" => match serde_json::from_value::<JavaChoice>(raw.clone()) {
                Ok(_) => {
                    current.insert("installer".to_string(), raw);
                }
                Err(err) => warnings.push(ConfigWarning::defaulted(
                    Some("java.installer"),
                    err.to_string(),
                )),
            },
            _ => warnings.push(ConfigWarning::ignored(
                format!("java.{field}"),
                "未知配置项",
            )),
        }
    }
    serde_json::from_value(Value::Object(current)).expect("逐项恢复后的 java 段应当可以反序列化")
}

/// 解析 `accounts` 数组：坏条目单独丢弃。
fn parse_accounts(
    body: Value,
    fallback: Vec<AccountConfig>,
    warnings: &mut Vec<ConfigWarning>,
) -> Vec<AccountConfig> {
    let Value::Array(items) = body else {
        warnings.push(ConfigWarning::defaulted(
            Some("accounts"),
            "该段不是 JSON 数组",
        ));
        return fallback;
    };
    let mut accounts = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        match serde_json::from_value::<AccountConfig>(item) {
            Ok(account) => accounts.push(account),
            Err(err) => warnings.push(ConfigWarning::ignored(
                format!("accounts[{index}]"),
                err.to_string(),
            )),
        }
    }
    accounts
}

/// 解析实例 `launch` 覆盖层：逐字段恢复，未知字段忽略，坏字段回退全局。
pub(super) fn parse_launch_overrides(
    entries: Map<String, Value>,
    warnings: &mut Vec<ConfigWarning>,
) -> LaunchOverrides {
    let mut valid = Map::new();
    for (field, raw) in entries {
        let known = LAUNCH_OVERRIDE_FIELDS.contains(&field.as_str());
        let mut single = Map::new();
        single.insert(field.clone(), raw.clone());
        match serde_json::from_value::<LaunchOverrides>(Value::Object(single)) {
            Ok(_) => {
                valid.insert(field, raw);
            }
            Err(err) if known => {
                warnings.push(ConfigWarning::fallback_global(
                    Some(format!("launch.{field}")),
                    err.to_string(),
                ));
            }
            Err(_) => {
                warnings.push(ConfigWarning::ignored(
                    format!("launch.{field}"),
                    "未知配置项",
                ));
            }
        }
    }
    serde_json::from_value(Value::Object(valid))
        .expect("逐字段恢复后的实例 launch 段应当可以反序列化")
}
