//! `java` —— Java 管理：列出、添加、删除、搜索本机。

pub(crate) mod add;
pub(crate) mod list;
pub(crate) mod remove;
pub(crate) mod search;

use crate::config::JavaConfig;

/// 列表里名称后面的路径与缓存版本：`/path（Java 17 / x86_64）`。
pub(crate) fn summary(java: &JavaConfig) -> String {
    format!(
        "{}（Java {} / {}）",
        dmcl_java::executable(&java.path).display(),
        java.major,
        java.arch.name()
    )
}
