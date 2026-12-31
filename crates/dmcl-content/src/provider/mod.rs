//! 在线内容提供方：Modrinth 与 CurseForge。
//!
//! 平台差异全部收进实现里；调用方只通过 [`Providers`] 和跨源统一的模型访问。

mod curseforge;
mod modrinth;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use dmcl_mirror::Source;
use tokio::task::JoinSet;

pub use curseforge::effective_api_key;

use crate::model::{
    Category, Channel, ContentType, IdentifiedVersion, Loader, LoaderTag, ProjectRef,
    ProjectSummary, ProjectVersion, ProviderId, SortTag, VersionSummary,
};

/// 某个平台某个内容类型的筛选选项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProviderOptions {
    pub categories: Vec<Category>,
    pub loaders: Vec<LoaderTag>,
    pub sorts: Vec<SortTag>,
}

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

/// 单个平台的查询接口；只在 crate 内部使用。
#[async_trait]
pub(crate) trait Provider: Send + Sync + 'static {
    async fn search(&self, query: &SearchQuery) -> Result<SearchPage>;
    async fn projects(&self, ids: &[String]) -> Result<Vec<ProjectSummary>>;
    /// 按平台项目 slug 查项目摘要；平台不支持或不存在时返回 `None`。
    async fn project_by_slug(
        &self,
        _slug: &str,
        _kind: ContentType,
    ) -> Result<Option<ProjectSummary>> {
        Ok(None)
    }
    /// 平台支持用于筛选的类别、加载器和排序项。
    async fn options(&self, kind: ContentType) -> Result<ProviderOptions>;
    /// 项目支持的 Minecraft 游戏版本列表，用于详情页先展示折叠分组、展开时再取具体版本。
    async fn game_versions(&self, project: &str) -> Result<Vec<String>>;
    /// 版本摘要列表，用于展示和选择；不包含依赖关系。
    async fn version_summaries(
        &self,
        project: &str,
        filter: &VersionFilter,
    ) -> Result<Vec<VersionSummary>>;
    /// 当前游戏版本与加载器下的最新兼容版本：先正式版，没有就回退测试版、内测版。
    ///
    /// 默认实现按渠道最多查询三次；平台实现可在一次请求内完成并覆盖。版本查询结果会
    /// 按请求参数在进程内缓存，供重复的 [`Self::version`] 与版本列表调用复用。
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
            let listed = self.version_summaries(project, &filter).await?;
            if let Some(picked) = listed.first() {
                return Ok(Some(picked.clone()));
            }
        }
        Ok(None)
    }
    /// 单个完整版本，包含依赖关系；依赖解析只能使用这个接口。
    async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion>;
    /// 按 (项目 id, 版本 / 文件 id) 批量取完整版本；作为 [`Self::version`] 的批量方法。
    ///
    /// 默认按 [`VERSION_BATCH_SIZE`] 分块并发调用 [`Self::version`]；平台有更高效的批量
    /// 接口时可以覆盖。任一版本不存在或不属于对应项目时整体返回错误。
    async fn versions(
        self: Arc<Self>,
        requests: &[(String, String)],
    ) -> Result<Vec<ProjectVersion>> {
        let mut out = Vec::with_capacity(requests.len());
        for chunk in requests.chunks(VERSION_BATCH_SIZE) {
            let mut joins = JoinSet::new();
            for (project, version_id) in chunk {
                let provider = Arc::clone(&self);
                let project = project.clone();
                let version_id = version_id.clone();
                joins.spawn(async move { provider.version(&project, &version_id).await });
            }
            while let Some(joined) = joins.join_next().await {
                match joined {
                    Ok(result) => out.push(result?),
                    Err(err) => {
                        return Err(anyhow!("批量获取版本的后台任务异常终止：{err}"));
                    }
                }
            }
        }
        Ok(out)
    }
    /// 按本地整合包归档识别平台项目并下载项目图标；无法识别或没有图标时返回 `None`。
    async fn modpack_icon(&self, _archive: &Path, _name: &str) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
    /// 下载该平台文件时需附加的请求头；平台不需要鉴权时为空。
    fn download_headers(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// 版本的文件详情页地址；项目页由 [`ProjectSummary::page_url`] 提供。
    fn version_page_url(
        &self,
        project: &ProjectSummary,
        version: &VersionSummary,
    ) -> Option<String>;
}

/// 平台用本地文件反查项目与版本；哈希算法和缓存都由实现自己处理。
#[async_trait]
pub(crate) trait Identifier: Send + Sync {
    async fn identify(&self, paths: &[PathBuf]) -> Result<HashMap<PathBuf, IdentifiedVersion>>;
}

#[derive(Clone)]
struct ProviderEntry {
    id: ProviderId,
    provider: Arc<dyn Provider>,
    identifier: Arc<dyn Identifier>,
}

impl ProviderEntry {
    fn new<P: Provider + Identifier + 'static>(id: ProviderId, provider: Arc<P>) -> Self {
        let query: Arc<dyn Provider> = provider.clone();
        let identifier: Arc<dyn Identifier> = provider;
        Self {
            id,
            provider: query,
            identifier,
        }
    }
}

/// 持有已注册的在线内容源；顺序即识别结果和展示优先级的顺序。
#[derive(Clone, Default)]
pub struct Providers {
    entries: Vec<ProviderEntry>,
}

impl Providers {
    /// 注册 Modrinth 和可用的 CurseForge；没有可用 key 时只注册 Modrinth。
    pub fn new(source: Source, curseforge_api_key: Option<&str>) -> Self {
        let mut entries = vec![ProviderEntry::new(
            ProviderId::Modrinth,
            Arc::new(modrinth::Modrinth::new(source.clone())),
        )];
        if let Some(api_key) = effective_api_key(curseforge_api_key) {
            entries.push(ProviderEntry::new(
                ProviderId::CurseForge,
                Arc::new(curseforge::CurseForge::new(source, api_key)),
            ));
        }
        Self { entries }
    }

    #[cfg(test)]
    pub(crate) fn from_provider_entries<P: Provider + Identifier + 'static>(
        entries: Vec<(ProviderId, Arc<P>)>,
    ) -> Self {
        Self {
            entries: entries
                .into_iter()
                .map(|(id, provider)| ProviderEntry::new(id, provider))
                .collect(),
        }
    }

    /// 已注册内容源，按注册顺序返回。
    pub fn ids(&self) -> Vec<ProviderId> {
        self.entries.iter().map(|entry| entry.id).collect()
    }

    fn provider(&self, provider: ProviderId) -> Result<&dyn Provider> {
        self.entries
            .iter()
            .find(|entry| entry.id == provider)
            .map(|entry| entry.provider.as_ref())
            .ok_or_else(|| anyhow!("未注册内容源 {}", provider.display_name()))
    }

    /// 在单个内容源内搜索。
    pub async fn search(&self, provider: ProviderId, query: &SearchQuery) -> Result<SearchPage> {
        self.provider(provider)?.search(query).await
    }

    /// 按 slug 查单个内容源下的项目摘要。
    pub async fn project_by_slug(
        &self,
        provider: ProviderId,
        slug: &str,
        kind: ContentType,
    ) -> Result<Option<ProjectSummary>> {
        self.provider(provider)?.project_by_slug(slug, kind).await
    }

    /// 取单个内容源在指定内容类型下的筛选选项。
    pub async fn options(
        &self,
        provider: ProviderId,
        kind: ContentType,
    ) -> Result<ProviderOptions> {
        self.provider(provider)?.options(kind).await
    }

    /// 项目支持的 Minecraft 游戏版本列表。
    pub async fn game_versions(&self, project: &ProjectRef) -> Result<Vec<String>> {
        self.provider(project.provider)?
            .game_versions(&project.id)
            .await
    }

    /// 项目的版本摘要列表。
    pub async fn version_summaries(
        &self,
        project: &ProjectRef,
        filter: &VersionFilter,
    ) -> Result<Vec<VersionSummary>> {
        self.provider(project.provider)?
            .version_summaries(&project.id, filter)
            .await
    }

    /// 当前游戏版本与加载器下的最新兼容版本。
    pub async fn latest_version(
        &self,
        project: &ProjectRef,
        game_version: Option<&str>,
        loader: Option<&str>,
    ) -> Result<Option<VersionSummary>> {
        self.provider(project.provider)?
            .latest_version(&project.id, game_version, loader)
            .await
    }

    /// 单个完整版本，包含依赖关系。
    pub async fn version(&self, project: &ProjectRef, version_id: &str) -> Result<ProjectVersion> {
        self.provider(project.provider)?
            .version(&project.id, version_id)
            .await
    }

    /// 按 (项目, 版本 / 文件 id) 批量取完整版本；作为 [`Self::version`] 的批量方法。
    ///
    /// 返回以请求对为键的表；任一版本不存在或不属于对应项目时整体返回错误。
    pub async fn versions(
        &self,
        requests: &[(ProjectRef, String)],
    ) -> Result<HashMap<(ProjectRef, String), ProjectVersion>> {
        if requests.is_empty() {
            return Ok(HashMap::new());
        }
        let mut by_provider: BTreeMap<ProviderId, Vec<(String, String)>> = BTreeMap::new();
        for (project, version_id) in requests {
            by_provider
                .entry(project.provider)
                .or_default()
                .push((project.id.clone(), version_id.clone()));
        }
        let mut out = HashMap::new();
        for (provider_id, batch) in by_provider {
            let entry = self
                .entries
                .iter()
                .find(|entry| entry.id == provider_id)
                .cloned()
                .ok_or_else(|| anyhow!("未注册内容源 {}", provider_id.display_name()))?;
            let versions = entry.provider.versions(&batch).await?;
            for version in versions {
                out.insert((version.project.clone(), version.id.clone()), version);
            }
        }
        Ok(out)
    }

    /// 按本地整合包归档识别平台项目并下载项目图标；未注册该内容源或查询失败时返回错误。
    pub async fn modpack_icon(
        &self,
        provider: ProviderId,
        archive: &Path,
        name: &str,
    ) -> Result<Option<Vec<u8>>> {
        self.provider(provider)?.modpack_icon(archive, name).await
    }

    /// 下载指定内容源的文件时需附加的请求头；未注册该内容源时返回错误。
    pub fn download_headers(&self, provider: ProviderId) -> Result<Vec<(String, String)>> {
        Ok(self.provider(provider)?.download_headers())
    }

    /// 版本的文件详情页地址。
    pub fn version_page_url(
        &self,
        project: &ProjectSummary,
        version: &VersionSummary,
    ) -> Option<String> {
        self.entries
            .iter()
            .find(|entry| entry.id == project.project.provider)?
            .provider
            .version_page_url(project, version)
    }

    /// 按提供方并发批量取项目摘要；有内容源未注册或请求失败时返回错误。
    pub async fn projects(
        &self,
        projects: &[ProjectRef],
    ) -> Result<HashMap<ProjectRef, ProjectSummary>> {
        if projects.is_empty() {
            return Ok(HashMap::new());
        }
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
            let Some(entry) = self
                .entries
                .iter()
                .find(|entry| entry.id == provider_id)
                .cloned()
            else {
                bail!("未注册内容源 {}", provider_id.display_name());
            };
            let provider = Arc::clone(&entry.provider);
            joins.spawn(async move {
                provider
                    .projects(&ids)
                    .await
                    .map(|projects| (provider_id, projects))
                    .with_context(|| format!("获取 {} 项目摘要失败", provider_id.display_name()))
            });
        }
        let mut out = HashMap::new();
        let mut failure = None;
        while let Some(joined) = joins.join_next().await {
            match joined {
                Ok(Ok((_, projects))) => {
                    for project in projects {
                        out.insert(project.project.clone(), project);
                    }
                }
                Ok(Err(err)) => {
                    failure.get_or_insert(err);
                }
                Err(err) => {
                    failure.get_or_insert(anyhow!("批量获取项目摘要的任务异常终止：{err}"));
                }
            }
        }
        if let Some(err) = failure {
            return Err(err);
        }
        Ok(out)
    }

    /// 只查询传入的内容源；按注册顺序合并每个路径的命中，单个源失败不影响其他源。
    ///
    /// 未注册的 `ProviderId` 直接忽略，传入空列表返回空结果。
    pub async fn identify(
        &self,
        providers: &[ProviderId],
        paths: &[PathBuf],
    ) -> HashMap<PathBuf, Vec<IdentifiedVersion>> {
        if providers.is_empty() || paths.is_empty() {
            return HashMap::new();
        }

        let mut joins = JoinSet::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if !providers.contains(&entry.id) {
                continue;
            }
            let identifier = Arc::clone(&entry.identifier);
            let paths = paths.to_vec();
            joins.spawn(async move { (index, identifier.identify(&paths).await) });
        }

        let mut results: Vec<Option<HashMap<PathBuf, IdentifiedVersion>>> =
            std::iter::repeat_with(|| None)
                .take(self.entries.len())
                .collect();
        while let Some(joined) = joins.join_next().await {
            match joined {
                Ok((index, Ok(found))) => results[index] = Some(found),
                Ok((_, Err(_))) => {}
                Err(err) => eprintln!("识别本地内容的后台任务异常终止：{err}"),
            }
        }

        let mut out: HashMap<PathBuf, Vec<IdentifiedVersion>> = HashMap::new();
        for found in results.into_iter().flatten() {
            for (path, version) in found {
                out.entry(path).or_default().push(version);
            }
        }
        out
    }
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

/// 默认批量版本查询每块并发调用 `version` 的请求数。
const VERSION_BATCH_SIZE: usize = 8;

/// 下载图标等二进制资源；404 返回 `None`，其余失败返回错误。
async fn fetch_bytes_if_present(source: &Source, url: &str) -> Result<Option<Vec<u8>>> {
    let response = source.client().get(url).send().await?;
    if response.status().as_u16() == 404 {
        return Ok(None);
    }
    let response = response.error_for_status()?;
    Ok(Some(response.bytes().await?.to_vec()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{IdentifiedVersion, ProjectRef};

    struct Fake {
        provider: ProviderId,
        project: &'static str,
        fail_search: bool,
        fail_projects: bool,
    }

    impl Fake {
        fn new(provider: ProviderId, project: &'static str) -> Self {
            Self {
                provider,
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

    fn fake_version(provider: ProviderId, project: &str, id: &str) -> ProjectVersion {
        VersionSummary {
            project: ProjectRef::new(provider, project),
            id: id.to_string(),
            version: None,
            display_name: id.to_string(),
            channel: Channel::Release,
            published: time::OffsetDateTime::UNIX_EPOCH,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: Vec::new(),
        }
        .with_relations(Vec::new())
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

        async fn options(&self, _kind: ContentType) -> Result<ProviderOptions> {
            Ok(ProviderOptions::default())
        }

        async fn game_versions(&self, _project: &str) -> Result<Vec<String>> {
            unimplemented!()
        }

        async fn version_summaries(
            &self,
            _project: &str,
            _filter: &VersionFilter,
        ) -> Result<Vec<VersionSummary>> {
            unimplemented!()
        }

        async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion> {
            if project == self.project {
                Ok(fake_version(self.provider, project, version_id))
            } else {
                bail!("版本不存在：{project}/{version_id}")
            }
        }

        fn version_page_url(
            &self,
            _project: &ProjectSummary,
            _version: &VersionSummary,
        ) -> Option<String> {
            None
        }
    }

    #[async_trait]
    impl Identifier for Fake {
        async fn identify(&self, paths: &[PathBuf]) -> Result<HashMap<PathBuf, IdentifiedVersion>> {
            Ok(paths
                .iter()
                .map(|path| {
                    (
                        path.clone(),
                        IdentifiedVersion {
                            project: ProjectRef::new(self.provider, self.project),
                            id: "v".to_string(),
                            version: Some("1".to_string()),
                        },
                    )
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
    async fn identify_keeps_every_provider_hit_in_registration_order() {
        let path =
            std::env::temp_dir().join(format!("dmcl-content-identify-{}", std::process::id()));
        std::fs::write(&path, b"mod bytes").unwrap();

        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, "md")),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(Fake::new(ProviderId::CurseForge, "cf")),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(Fake::new(ProviderId::CurseForge, "cf2")),
            ),
        ]);

        let found = providers
            .identify(
                &[
                    ProviderId::Modrinth,
                    ProviderId::CurseForge,
                    ProviderId::CurseForge,
                ],
                std::slice::from_ref(&path),
            )
            .await;
        let projects: Vec<&str> = found[&path]
            .iter()
            .map(|version| version.project.id.as_str())
            .collect();
        assert_eq!(projects, ["md", "cf", "cf2"]);

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn identify_only_queries_selected_providers() {
        let path =
            std::env::temp_dir().join(format!("dmcl-content-identify-for-{}", std::process::id()));
        std::fs::write(&path, b"mod bytes").unwrap();
        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, "md")),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(Fake::new(ProviderId::CurseForge, "cf")),
            ),
        ]);

        let found = providers
            .identify(&[ProviderId::Modrinth], std::slice::from_ref(&path))
            .await;
        assert_eq!(found[&path].len(), 1);
        assert_eq!(found[&path][0].project.id, "md");

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn search_reports_failure_per_provider() {
        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::CurseForge,
                Arc::new(Fake {
                    fail_search: true,
                    ..Fake::new(ProviderId::CurseForge, "cf")
                }),
            ),
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, "md")),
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
        assert_eq!(
            providers.ids(),
            [ProviderId::CurseForge, ProviderId::Modrinth]
        );
        assert!(
            providers
                .search(ProviderId::CurseForge, &query)
                .await
                .is_err()
        );
        let page = providers
            .search(ProviderId::Modrinth, &query)
            .await
            .unwrap();
        assert_eq!(page.items[0].project.id, "md");
    }

    #[tokio::test]
    async fn projects_merges_sources() {
        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::CurseForge,
                Arc::new(Fake::new(ProviderId::CurseForge, "cf")),
            ),
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, "md")),
            ),
        ]);
        let refs = vec![
            ProjectRef::new(ProviderId::CurseForge, "7"),
            ProjectRef::new(ProviderId::Modrinth, "md"),
            ProjectRef::new(ProviderId::Modrinth, "other"),
        ];
        let found = providers.projects(&refs).await.unwrap();
        assert_eq!(found[&refs[0]].project.id, "7");
        assert_eq!(found[&refs[1]].project.id, "md");
        assert_eq!(found[&refs[2]].project.id, "other");
    }

    #[tokio::test]
    async fn projects_reports_failed_source() {
        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::CurseForge,
                Arc::new(Fake {
                    fail_projects: true,
                    ..Fake::new(ProviderId::CurseForge, "cf")
                }),
            ),
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, "md")),
            ),
        ]);
        let refs = vec![
            ProjectRef::new(ProviderId::CurseForge, "7"),
            ProjectRef::new(ProviderId::Modrinth, "md"),
        ];
        let err = providers.projects(&refs).await.unwrap_err();
        let message = format!("{err:#}");
        assert!(message.contains("CurseForge"), "{message}");
        assert!(message.contains("摘要请求失败"), "{message}");
    }

    #[tokio::test]
    async fn projects_rejects_unregistered_source() {
        let providers = Providers::from_provider_entries(vec![(
            ProviderId::Modrinth,
            Arc::new(Fake::new(ProviderId::Modrinth, "md")),
        )]);
        let refs = vec![ProjectRef::new(ProviderId::CurseForge, "7")];
        let err = providers.projects(&refs).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("未注册内容源 CurseForge"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn versions_batches_by_project_and_version() {
        let providers = Providers::from_provider_entries(vec![
            (
                ProviderId::Modrinth,
                Arc::new(Fake::new(ProviderId::Modrinth, "md")),
            ),
            (
                ProviderId::CurseForge,
                Arc::new(Fake::new(ProviderId::CurseForge, "cf")),
            ),
        ]);
        let requests = vec![
            (
                ProjectRef::new(ProviderId::Modrinth, "md"),
                "v1".to_string(),
            ),
            (
                ProjectRef::new(ProviderId::CurseForge, "cf"),
                "v2".to_string(),
            ),
        ];
        let found = providers.versions(&requests).await.unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[&requests[0]].id, "v1");
        assert_eq!(found[&requests[0]].project, requests[0].0);
        assert_eq!(found[&requests[1]].id, "v2");
        assert_eq!(found[&requests[1]].project, requests[1].0);
    }

    #[tokio::test]
    async fn versions_reports_missing_request() {
        let providers = Providers::from_provider_entries(vec![(
            ProviderId::Modrinth,
            Arc::new(Fake::new(ProviderId::Modrinth, "md")),
        )]);
        let requests = vec![(
            ProjectRef::new(ProviderId::Modrinth, "other"),
            "v1".to_string(),
        )];
        let err = providers.versions(&requests).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("版本不存在：other/v1"),
            "{err:#}"
        );
    }
}
