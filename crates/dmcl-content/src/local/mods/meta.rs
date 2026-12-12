//! 模组元数据里与展示相关的字段。

use crate::model::ModLoader;

/// 一个加载器格式解析出的展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedMeta {
    pub(crate) loader: Option<ModLoader>,
    /// 元数据里的模组 id；只有 FML 服务或 coremod 清单标记时没有。
    pub(crate) id: Option<String>,
    /// 显示名；元数据没有提供时回退到 `id`。
    pub(crate) name: String,
    pub(crate) version: Option<String>,
    pub(crate) description: Option<String>,
    /// 图标原始字节，通常是 PNG。
    pub(crate) icon: Option<Vec<u8>>,
}
