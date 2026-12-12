//! 内容提供方抽象。
//!
//! 平台差异全部收进实现里；调用方只看到跨源统一的模型。

pub mod modrinth;

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;

use crate::model::{
    Channel, ContentType, HashKind, Loader, ProjectSummary, ProjectVersion, ProviderId,
};

/// 一个内容提供方。
#[async_trait]
pub trait Provider: Send + Sync {
    async fn search(&self, query: &SearchQuery) -> Result<SearchPage>;
    async fn projects(&self, ids: &[String]) -> Result<Vec<ProjectSummary>>;
    async fn versions(&self, project: &str, filter: &VersionFilter) -> Result<Vec<ProjectVersion>>;
    async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion>;
    async fn categories(&self, kind: ContentType) -> Result<Vec<Category>>;
    async fn loaders(&self, kind: ContentType) -> Result<Vec<Loader>>;
    /// 识别本地文件时使用的哈希算法。
    fn hash_kind(&self) -> HashKind;
    /// 用本地文件哈希反查版本。
    async fn identify(&self, hashes: &[String]) -> Result<Vec<IdentifiedFile>>;
}

/// 持有仓库并记住它对应哪个源。顺序即识别归属的优先级。
#[derive(Default)]
pub struct Providers {
    entries: Vec<(ProviderId, Arc<dyn Provider>)>,
}

impl Providers {
    pub fn new(entries: Vec<(ProviderId, Arc<dyn Provider>)>) -> Self {
        Self { entries }
    }

    pub fn get(&self, provider: ProviderId) -> Option<&dyn Provider> {
        self.entries
            .iter()
            .find(|(id, _)| *id == provider)
            .map(|(_, repo)| repo.as_ref())
    }

    pub fn iter(&self) -> impl Iterator<Item = &dyn Provider> {
        self.entries.iter().map(|(_, provider)| provider.as_ref())
    }

    /// 连同提供方 id 一起遍历，搜索按源返回时用。
    pub fn iter_with_id(&self) -> impl Iterator<Item = (ProviderId, &dyn Provider)> {
        self.entries
            .iter()
            .map(|(id, provider)| (*id, provider.as_ref()))
    }
}

/// 搜索条件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub kind: ContentType,
    pub game_version: Option<String>,
    /// 平台加载器 id。
    pub loader: Option<String>,
    pub category: Option<String>,
    pub sort: Sort,
    pub offset: u32,
    pub limit: u32,
}

/// 一页搜索结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPage {
    pub items: Vec<ProjectSummary>,
    /// 平台给的总数；Modrinth 从 `X-Total-Hits` 取。
    pub total: Option<u64>,
}

/// 版本列表的过滤条件。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VersionFilter {
    pub game_version: Option<String>,
    /// 平台加载器 id。
    pub loader: Option<String>,
    /// 允许的发布渠道（含更稳定的渠道）。
    pub channel: Option<Channel>,
    /// 按发布时间从新到旧，最多返回多少条：界面传页大小，求解传 1。
    pub limit: u32,
}

/// 本地文件反查到的版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifiedFile {
    /// 调用方传入的哈希，原样带回。
    pub hash: String,
    pub version: ProjectVersion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Category {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Relevance,
    Downloads,
    Updated,
    Name,
}

/// 查询参数里的值做百分号编码。
pub(crate) fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// 项目 id 列表编码成 JSON 数组，用于批量查询。
pub(crate) fn json_array(values: &[String]) -> String {
    serde_json::to_string(values).expect("字符串数组总能序列化")
}
