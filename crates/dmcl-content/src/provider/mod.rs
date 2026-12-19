//! 内容提供方抽象。
//!
//! 平台差异全部收进实现里；调用方只看到跨源统一的模型。

pub mod curseforge;
pub mod modrinth;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use tokio::task::JoinSet;

pub use curseforge::{CURSEFORGE_API_KEY, CurseForge, effective_api_key};

pub use crate::model::Category;
use crate::model::{
    Channel, ContentType, HashKind, IdentifiedVersion, Loader, LoaderTag, ProjectRef,
    ProjectSummary, ProjectVersion, ProviderId, SortTag, VersionSummary,
};

/// 渠道回退选择：优先最新正式版，没有则最新测试版，再没有则最新内测版。
///
/// 按渠道保留发布时间最新的一项，不依赖平台返回顺序；最后用 `finish` 取回退值。
/// 每项同时携带一份平台原始数据，调用方可以复用，避免再按版本 id 查询一次详情。
pub(crate) struct LatestChannelPicker<T = ()> {
    release: Option<(VersionSummary, T)>,
    beta: Option<(VersionSummary, T)>,
    alpha: Option<(VersionSummary, T)>,
}

impl<T> Default for LatestChannelPicker<T> {
    fn default() -> Self {
        Self {
            release: None,
            beta: None,
            alpha: None,
        }
    }
}

impl<T> LatestChannelPicker<T> {
    pub(crate) fn push(&mut self, version: VersionSummary, payload: T) {
        let slot = match version.channel {
            Channel::Release => &mut self.release,
            Channel::Beta => &mut self.beta,
            Channel::Alpha => &mut self.alpha,
        };
        let newer = slot.as_ref().is_none_or(|(current, _)| {
            version.published > current.published
                || (version.published == current.published && version.id > current.id)
        });
        if newer {
            *slot = Some((version, payload));
        }
    }

    pub(crate) fn finish(self) -> Option<(VersionSummary, T)> {
        self.release.or(self.beta).or(self.alpha)
    }
}

impl From<Loader> for LoaderTag {
    fn from(loader: Loader) -> Self {
        let (id, name) = match loader {
            Loader::Fabric => ("fabric", "Fabric"),
            Loader::Quilt => ("quilt", "Quilt"),
            Loader::Forge => ("forge", "Forge"),
            Loader::NeoForge => ("neoforge", "NeoForge"),
            Loader::LiteLoader => ("liteloader", "LiteLoader"),
            Loader::Rift => ("rift", "Rift"),
        };
        LoaderTag::new(id, name)
    }
}

/// 一个内容提供方。
#[async_trait]
pub trait Provider: Send + Sync {
    async fn search(&self, query: &SearchQuery) -> Result<SearchPage>;
    async fn projects(&self, ids: &[String]) -> Result<Vec<ProjectSummary>>;
    /// 项目支持的 Minecraft 游戏版本列表，用于详情页先展示折叠分组、展开时再取具体版本。
    async fn game_versions(&self, project: &str) -> Result<Vec<String>>;
    /// 版本摘要列表，用于展示和选择；不包含依赖关系。
    async fn versions(&self, project: &str, filter: &VersionFilter) -> Result<Vec<VersionSummary>>;
    /// 当前游戏版本与加载器下的最新兼容版本：先正式版，没有就回退测试版、内测版。
    ///
    /// 默认实现按渠道最多查询三次；平台实现可在一次请求内完成并覆盖。部分平台实现会
    /// 在内部暂存选中版本的原始数据，供紧接着对同一项目、同一版本 id 的 [`Self::version`]
    /// 调用复用；未被消费的条目会被该项目下一次 `latest_version` 替换。
    async fn latest_version(
        &self,
        project: &str,
        game_version: Option<&str>,
        loader: Option<&str>,
    ) -> Result<Option<VersionSummary>> {
        for channel in [Channel::Release, Channel::Beta, Channel::Alpha] {
            let filter = VersionFilter {
                game_version: game_version.map(str::to_string),
                loader: loader.map(str::to_string),
                channel: Some(channel),
                limit: 1,
            };
            let listed = self.versions(project, &filter).await?;
            if let Some(picked) = listed.first() {
                return Ok(Some(picked.clone()));
            }
        }
        Ok(None)
    }
    /// 单个完整版本，包含依赖关系；依赖解析只能使用这个接口。
    async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion>;
    /// 版本的文件详情页地址；项目页由 [`ProjectSummary::page_url`] 提供。
    fn version_page_url(
        &self,
        project: &ProjectSummary,
        version: &VersionSummary,
    ) -> Option<String>;
    async fn categories(&self, kind: ContentType) -> Result<Vec<Category>>;
    /// 平台支持用于筛选的加载器（id + 展示名）。
    async fn loaders(&self, kind: ContentType) -> Result<Vec<LoaderTag>>;
    /// 平台支持的排序项（id + 中文展示名），按展示顺序排列，第一项为默认排序。
    fn sorts(&self) -> Vec<SortTag>;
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

    fn provider_entry(&self, provider: ProviderId) -> Option<&Arc<dyn Provider>> {
        self.entries
            .iter()
            .find(|(id, _)| *id == provider)
            .map(|(_, entry)| entry)
    }

    pub fn get(&self, provider: ProviderId) -> Option<&dyn Provider> {
        self.provider_entry(provider)
            .map(|provider| provider.as_ref())
    }

    pub fn iter(&self) -> impl Iterator<Item = &dyn Provider> {
        self.entries.iter().map(|(_, provider)| provider.as_ref())
    }

    /// 逐个源并发搜索，结果顺序与注册顺序一致；单个源失败不影响其它源。
    pub async fn search(&self, query: &SearchQuery) -> Vec<(ProviderId, Result<SearchPage>)> {
        let mut joins = JoinSet::new();
        for (index, (_id, provider)) in self.entries.iter().cloned().enumerate() {
            let query = query.clone();
            joins.spawn(async move { (index, provider.search(&query).await) });
        }
        let mut results: Vec<Option<Result<SearchPage>>> = std::iter::repeat_with(|| None)
            .take(self.entries.len())
            .collect();
        while let Some(joined) = joins.join_next().await {
            if let Ok((index, result)) = joined {
                results[index] = Some(result);
            }
        }
        self.entries
            .iter()
            .zip(results)
            .map(|((id, _), result)| {
                (
                    *id,
                    result.unwrap_or_else(|| Err(anyhow!("内容源搜索任务异常终止"))),
                )
            })
            .collect()
    }

    /// 按提供方并发批量取项目摘要；单个源或单次请求失败时跳过该源。
    pub async fn projects(&self, projects: &[ProjectRef]) -> HashMap<ProjectRef, ProjectSummary> {
        let mut by_provider: BTreeMap<ProviderId, Vec<String>> = BTreeMap::new();
        for project in projects {
            by_provider
                .entry(project.provider)
                .or_default()
                .push(project.id.clone());
        }

        let mut joins = JoinSet::new();
        for (provider_id, mut ids) in by_provider {
            ids.sort();
            ids.dedup();
            let Some(provider) = self.provider_entry(provider_id).cloned() else {
                continue;
            };
            joins.spawn(async move { provider.projects(&ids).await });
        }
        let mut out = HashMap::new();
        while let Some(joined) = joins.join_next().await {
            match joined {
                Ok(Ok(projects)) => {
                    for project in projects {
                        out.insert(project.project.clone(), project);
                    }
                }
                Ok(Err(_)) => {}
                Err(err) => eprintln!("批量获取项目摘要的后台任务异常终止：{err}"),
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

        let mut computed: HashMap<HashKind, HashMap<String, Vec<PathBuf>>> = HashMap::new();
        let mut joins = JoinSet::new();
        for (index, (_id, provider)) in self.entries.iter().cloned().enumerate() {
            let kind = provider.hash_kind();
            if let std::collections::hash_map::Entry::Vacant(entry) = computed.entry(kind) {
                let hashes = match kind {
                    HashKind::Sha1 => sha1_map(files),
                    HashKind::Murmur2 => {
                        let paths: Vec<PathBuf> = files
                            .iter()
                            .filter(|(_, sha1)| !sha1.is_empty())
                            .map(|(path, _)| path.clone())
                            .collect();
                        curseforge::fingerprint_hashes(paths).await
                    }
                };
                entry.insert(hashes);
            }
            let by_hash = computed.get(&kind).expect("哈希表已计算");
            let hashes: Vec<String> = by_hash.keys().cloned().collect();
            joins.spawn(async move {
                let found = provider.identify(&hashes).await;
                (index, kind, found)
            });
        }

        let mut results: Vec<Option<(HashKind, Vec<HashMatch>)>> = std::iter::repeat_with(|| None)
            .take(self.entries.len())
            .collect();
        while let Some(joined) = joins.join_next().await {
            match joined {
                Ok((index, kind, Ok(found))) => results[index] = Some((kind, found)),
                Ok((_, _, Err(_))) => {}
                Err(err) => eprintln!("识别本地内容的后台任务异常终止：{err}"),
            }
        }

        let mut out = Vec::new();
        for result in results.into_iter().flatten() {
            let (kind, found) = result;
            let by_hash = computed.get(&kind).expect("哈希表已计算");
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
    /// 只要支持这个加载器 id 的项目。
    pub loader: Option<String>,
    pub category: Option<String>,
    /// 平台排序项 id。
    pub sort: String,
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
    /// 只要支持这个加载器 id 的版本。
    pub loader: Option<String>,
    /// 允许的发布渠道（含更稳定的渠道）。
    pub channel: Option<Channel>,
    /// 按发布时间从新到旧，最多返回多少条；安装时通常传 1。
    pub limit: u32,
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

pub(crate) fn non_empty_version(value: String) -> Option<String> {
    (!value.trim().is_empty()).then_some(value)
}

/// 保持原顺序去重。
pub(crate) fn dedup<T: Eq>(values: Vec<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IdentifiedVersion, ProjectRef};

    struct Fake {
        provider: ProviderId,
        hash_kind: HashKind,
        project: &'static str,
        fail_search: bool,
        fail_projects: bool,
    }

    impl Fake {
        fn new(provider: ProviderId, hash_kind: HashKind, project: &'static str) -> Self {
            Self {
                provider,
                hash_kind,
                project,
                fail_search: false,
                fail_projects: false,
            }
        }
    }

    fn fake_summary(provider: ProviderId, id: &str) -> ProjectSummary {
        ProjectSummary {
            project: ProjectRef::new(provider, id),
            slug: id.to_string(),
            page_url: String::new(),
            name: id.to_string(),
            description: String::new(),
            categories: Vec::new(),
            loaders: Vec::new(),
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 0,
        }
    }

    #[async_trait]
    impl Provider for Fake {
        async fn search(&self, _query: &SearchQuery) -> Result<SearchPage> {
            if self.fail_search {
                return Err(anyhow!("搜索失败"));
            }
            Ok(SearchPage {
                items: vec![fake_summary(self.provider, self.project)],
                total: Some(1),
            })
        }

        async fn projects(&self, ids: &[String]) -> Result<Vec<ProjectSummary>> {
            if self.fail_projects {
                return Err(anyhow!("摘要请求失败"));
            }
            Ok(ids
                .iter()
                .map(|id| fake_summary(self.provider, id))
                .collect())
        }

        async fn game_versions(&self, _project: &str) -> Result<Vec<String>> {
            unimplemented!()
        }

        async fn versions(
            &self,
            _project: &str,
            _filter: &VersionFilter,
        ) -> Result<Vec<VersionSummary>> {
            unimplemented!()
        }

        async fn version(&self, _project: &str, _version_id: &str) -> Result<ProjectVersion> {
            unimplemented!()
        }

        fn version_page_url(
            &self,
            _project: &ProjectSummary,
            _version: &VersionSummary,
        ) -> Option<String> {
            None
        }

        async fn categories(&self, _kind: ContentType) -> Result<Vec<Category>> {
            unimplemented!()
        }

        async fn loaders(&self, _kind: ContentType) -> Result<Vec<LoaderTag>> {
            unimplemented!()
        }

        fn sorts(&self) -> Vec<SortTag> {
            Vec::new()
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
                        id: "v".to_string(),
                        version: Some("1".to_string()),
                    },
                })
                .collect())
        }
    }

    fn picker_version(id: &str, channel: Channel) -> VersionSummary {
        VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "p"),
            id: id.to_string(),
            version: Some(id.to_string()),
            display_name: id.to_string(),
            channel,
            published: time::OffsetDateTime::UNIX_EPOCH,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: Vec::new(),
        }
    }

    #[test]
    fn latest_channel_picker_falls_back_from_release_to_beta_to_alpha() {
        let mut picker = LatestChannelPicker::default();
        picker.push(picker_version("beta-2", Channel::Beta), ());
        picker.push(picker_version("alpha-3", Channel::Alpha), ());
        assert_eq!(picker.finish().unwrap().0.id, "beta-2");

        let mut picker = LatestChannelPicker::default();
        picker.push(picker_version("alpha-3", Channel::Alpha), ());
        assert_eq!(picker.finish().unwrap().0.id, "alpha-3");

        let mut picker = LatestChannelPicker::default();
        picker.push(picker_version("release-1", Channel::Release), ());
        assert_eq!(picker.finish().unwrap().0.id, "release-1");
    }

    #[test]
    fn latest_channel_picker_keeps_newest_within_channel_regardless_of_order() {
        let mut picker = LatestChannelPicker::default();
        let mut old_beta = picker_version("beta-old", Channel::Beta);
        old_beta.published = time::OffsetDateTime::from_unix_timestamp(10).unwrap();
        let mut new_beta = picker_version("beta-new", Channel::Beta);
        new_beta.published = time::OffsetDateTime::from_unix_timestamp(20).unwrap();
        picker.push(new_beta, ());
        picker.push(old_beta, ());
        assert_eq!(picker.finish().unwrap().0.id, "beta-new");

        let mut picker = LatestChannelPicker::default();
        let mut old_release = picker_version("release-old", Channel::Release);
        old_release.published = time::OffsetDateTime::from_unix_timestamp(10).unwrap();
        let mut new_release = picker_version("release-new", Channel::Release);
        new_release.published = time::OffsetDateTime::from_unix_timestamp(20).unwrap();
        picker.push(new_release, ());
        picker.push(old_release, ());
        assert_eq!(picker.finish().unwrap().0.id, "release-new");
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

    #[tokio::test]
    async fn search_keeps_registration_order_and_isolates_failures() {
        let providers = Providers::new(vec![
            (
                ProviderId::CurseForge,
                Arc::new(Fake {
                    fail_search: true,
                    ..Fake::new(ProviderId::CurseForge, HashKind::Murmur2, "cf")
                }),
            ),
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, HashKind::Sha1, "md")),
            ),
        ]);
        let query = SearchQuery {
            text: String::new(),
            kind: ContentType::Mod,
            game_version: None,
            loader: None,
            category: None,
            sort: String::new(),
            offset: 0,
            limit: 10,
        };
        let results = providers.search(&query).await;
        let ids: Vec<ProviderId> = results.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, [ProviderId::CurseForge, ProviderId::Modrinth]);
        assert!(results[0].1.is_err());
        let page = results[1].1.as_ref().unwrap();
        assert_eq!(page.items[0].project.id, "md");
    }

    #[tokio::test]
    async fn projects_merges_sources_and_skips_failed_source() {
        let providers = Providers::new(vec![
            (
                ProviderId::CurseForge,
                Arc::new(Fake {
                    fail_projects: true,
                    ..Fake::new(ProviderId::CurseForge, HashKind::Murmur2, "cf")
                }),
            ),
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, HashKind::Sha1, "md")),
            ),
        ]);
        let refs = vec![
            ProjectRef::new(ProviderId::CurseForge, "7"),
            ProjectRef::new(ProviderId::Modrinth, "md"),
            ProjectRef::new(ProviderId::Modrinth, "other"),
        ];
        let found = providers.projects(&refs).await;
        assert!(!found.contains_key(&refs[0]));
        assert_eq!(found[&refs[1]].project.id, "md");
        assert_eq!(found[&refs[2]].project.id, "other");
    }
}
