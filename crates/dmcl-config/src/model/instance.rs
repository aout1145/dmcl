//! 实例配置 `instance` 段的数据模型：分类与图标。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 实例图标的显式选择。
///
/// `instance.icon` 用 `null` 表示自动，`"custom"` 表示 `logo.png`，其余值表示固定内置图标。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceIcon {
    Custom,
    Release,
    Snapshot,
    Old,
    Forge,
    NeoForge,
    Fabric,
    OptiFine,
}

/// 实例配置里 `instance` 段的元数据。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InstanceMetadata {
    pub category: Option<String>,
    pub icon: Option<InstanceIcon>,
}

impl InstanceMetadata {
    /// 从整份实例配置文档里读取 `instance.category` 与 `instance.icon`。
    ///
    /// 坏字段按缺省处理；`format` 校验由调用方负责。
    pub(crate) fn from_document(document: &Map<String, Value>) -> Self {
        let Some(instance) = document.get("instance") else {
            return Self::default();
        };
        let category = instance
            .get("category")
            .and_then(Value::as_str)
            .and_then(|category| normalize_category(Some(category.to_string())));
        let icon = instance
            .get("icon")
            .and_then(|value| serde_json::from_value::<Option<InstanceIcon>>(value.clone()).ok())
            .flatten();
        Self { category, icon }
    }
}

/// 分类名归一化：去掉首尾空白，只剩空白时视为未分类。
pub(crate) fn normalize_category(category: Option<String>) -> Option<String> {
    category
        .map(|category| category.trim().to_string())
        .filter(|category| !category.is_empty())
}

/// 判断 `instance.icon` 的 JSON 值是否是受支持的选择；`null` 表示自动。
pub(crate) fn is_valid_icon_value(value: &Value) -> bool {
    serde_json::from_value::<Option<InstanceIcon>>(value.clone()).is_ok()
}
