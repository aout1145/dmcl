//! `java` —— Java 管理：列出、添加、删除、搜索本机。

pub(crate) mod add;
pub(crate) mod list;
pub(crate) mod remove;
pub(crate) mod search;

use crate::config::JavaInstallation;

/// 列表里版本与架构摘要：`Java 17 / x86_64`。
pub(crate) fn summary(java: &JavaInstallation) -> String {
    format!("Java {} / {}", java.major, java.arch.name())
}
