//! 内容提供方抽象。
//!
//! 平台差异全部收进实现里；调用方只看到跨源统一的模型。

pub mod curseforge;
pub mod modrinth;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;

pub use curseforge::{CurseForge, CURSEFORGE_API_KEY};

use crate::model::{
    Channel, ContentType, HashKind, IdentifiedVersion, Loader, ProjectRef, ProjectSummary,
    ProjectVersion, ProviderId,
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
    /// 用本地文件哈希反查版本；返回的 `hash` 原样带回。
    async fn identify(&self, hashes: &[String]) -> Result<Vec<HashMatch>>;
}

/// 平台按哈希反查到的版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashMatch {
    pub hash: String,
    pub version: IdentifiedVersion,
}

/// 一个本地文件在某个平台上识别到的版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifiedFile {
    pub path: PathBuf,
    pub version: IdentifiedVersion,
}

/// 持有提供方并记住它对应哪个源。顺序即搜索、识别结果和展示优先级的顺序。
#[derive(Default, Clone)]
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
    fn iter_with_id(&self) -> impl Iterator<Item = (ProviderId, &dyn Provider)> {
        self.entries
            .iter()
            .map(|(id, provider)| (*id, provider.as_ref()))
    }

    /// 逐个源搜索，顺序与注册顺序一致；单个源失败不影响其它源。
    pub async fn search(&self, query: &SearchQuery) -> Vec<(ProviderId, Result<SearchPage>)> {
        let mut out = Vec::new();
        for (id, provider) in self.iter_with_id() {
            out.push((id, provider.search(query).await));
        }
        out
    }

    /// 按提供方批量取项目摘要；单个源或单次请求失败时跳过该源。
    pub async fn projects(&self, projects: &[ProjectRef]) -> HashMap<ProjectRef, ProjectSummary> {
        let mut by_provider: BTreeMap<ProviderId, Vec<String>> = BTreeMap::new();
        for project in projects {
            by_provider
                .entry(project.provider)
                .or_default()
                .push(project.id.clone());
        }

        let mut out = HashMap::new();
        for (provider_id, mut ids) in by_provider {
            ids.sort();
            ids.dedup();
            let Some(provider) = self.get(provider_id) else {
                continue;
            };
            let Ok(projects) = provider.projects(&ids).await else {
                continue;
            };
            for project in projects {
                out.insert(project.project.clone(), project);
            }
        }
        out
    }

    /// 用本地文件识别版本：`files` 是扫描阶段已经算好 SHA1 的路径，按每个提供方要求的
    /// 哈希算法补齐（SHA1 直接复用，Murmur2 现算），按注册顺序返回全部命中。
    ///
    /// 同一种哈希只算一次，供多个提供方复用；某个源失败不影响其它源。
    pub async fn identify(&self, files: &[(PathBuf, String)]) -> Vec<IdentifiedFile> {
        if files.is_empty() {
            return Vec::new();
        }

        let mut out = Vec::new();
        let mut computed: HashMap<HashKind, HashMap<String, Vec<PathBuf>>> = HashMap::new();
        for provider in self.iter() {
            let kind = provider.hash_kind();
            let by_hash = match computed.get(&kind) {
                Some(hashes) => hashes,
                None => {
                    let hashes = match kind {
                        HashKind::Sha1 => sha1_map(files),
                        HashKind::Murmur2 => {
                            let paths: Vec<PathBuf> = files
                                .iter()
                                .filter(|(_, sha1)| !sha1.is_empty())
                                .map(|(path, _)| path.clone())
                                .collect();
                            curseforge::fingerprint_hashes(&paths).await
                        }
                    };
                    computed.insert(kind, hashes);
                    computed.get(&kind).expect("刚刚插入")
                }
            };
            let hashes: Vec<String> = by_hash.keys().cloned().collect();
            let Ok(found) = provider.identify(&hashes).await else {
                continue;
            };
            for hit in found {
                if let Some(paths) = by_hash.get(&hit.hash) {
                    for path in paths {
                        out.push(IdentifiedFile {
                            path: path.clone(),
                            version: hit.version.clone(),
                        });
                    }
                }
            }
        }
        out
    }
}

/// SHA1 → 路径列表；内容相同的多个文件都会保留。
fn sha1_map(files: &[(PathBuf, String)]) -> HashMap<String, Vec<PathBuf>> {
    let mut out: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for (path, sha1) in files {
        if !sha1.is_empty() {
            out.entry(sha1.clone()).or_default().push(path.clone());
        }
    }
    out
}

/// 搜索条件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub kind: ContentType,
    pub game_version: Option<String>,
    /// 只要支持这个加载器的项目。
    pub loader: Option<Loader>,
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
    /// 只要支持这个加载器的版本。
    pub loader: Option<Loader>,
    /// 允许的发布渠道（含更稳定的渠道）。
    pub channel: Option<Channel>,
    /// 按发布时间从新到旧，最多返回多少条；安装时通常传 1。
    pub limit: u32,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IdentifiedVersion, ProjectRef};

    struct Fake {
        provider: ProviderId,
        hash_kind: HashKind,
        project: &'static str,
    }

    impl Fake {
        fn new(provider: ProviderId, hash_kind: HashKind, project: &'static str) -> Self {
            Self {
                provider,
                hash_kind,
                project,
            }
        }
    }

    #[async_trait]
    impl Provider for Fake {
        async fn search(&self, _query: &SearchQuery) -> Result<SearchPage> {
            unimplemented!()
        }

        async fn projects(&self, _ids: &[String]) -> Result<Vec<ProjectSummary>> {
            unimplemented!()
        }

        async fn versions(
            &self,
            _project: &str,
            _filter: &VersionFilter,
        ) -> Result<Vec<ProjectVersion>> {
            unimplemented!()
        }

        async fn version(&self, _project: &str, _version_id: &str) -> Result<ProjectVersion> {
            unimplemented!()
        }

        async fn categories(&self, _kind: ContentType) -> Result<Vec<Category>> {
            unimplemented!()
        }

        async fn loaders(&self, _kind: ContentType) -> Result<Vec<Loader>> {
            unimplemented!()
        }

        fn hash_kind(&self) -> HashKind {
            self.hash_kind
        }

        async fn identify(&self, hashes: &[String]) -> Result<Vec<HashMatch>> {
            Ok(hashes
                .iter()
                .map(|hash| HashMatch {
                    hash: hash.clone(),
                    version: IdentifiedVersion {
                        project: ProjectRef::new(self.provider, self.project),
                        version: "1".to_string(),
                    },
                })
                .collect())
        }
    }

    #[tokio::test]
    async fn identify_keeps_every_provider_hit() {
        let path =
            std::env::temp_dir().join(format!("dmcl-content-identify-{}", std::process::id()));
        std::fs::write(&path, b"mod bytes").unwrap();

        let providers = Providers::new(vec![
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, HashKind::Sha1, "md")),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(Fake::new(ProviderId::CurseForge, HashKind::Sha1, "cf")),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(Fake::new(ProviderId::CurseForge, HashKind::Murmur2, "cf2")),
            ),
        ]);

        let files = [(path.clone(), "supplied-sha1".to_string())];
        let found = providers.identify(&files).await;
        let projects: Vec<&str> = found
            .iter()
            .map(|file| file.version.project.id.as_str())
            .collect();
        assert_eq!(projects, ["md", "cf", "cf2"]);
        assert!(found.iter().all(|file| file.path == path));

        let _ = std::fs::remove_file(&path);
    }
}
