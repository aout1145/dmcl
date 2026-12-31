//! CurseForge 内容源。
//!
//! 平台特有的数字 id、分页、加载器枚举和 Murmur2 指纹都收在这个实现里，对外只暴露
//! 跨源共用的模型。请求需要 API key，见 [`crate::effective_api_key`]。

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use dmcl_mirror::{RequestOptions, Source};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{
    Category, Identifier, LatestChannelPicker, Provider, ProviderOptions, SearchPage, SearchQuery,
    VersionFilter, dedup, encode_component, fetch_bytes_if_present,
};
use crate::model::{
    Channel, ContentType, IdentifiedVersion, LoaderTag, PackageFile, ProjectRef, ProjectSummary,
    ProjectVersion, ProviderId, Relation, RelationKind, SortTag, VersionSummary,
};

const BASE: &str = "https://api.curseforge.com/v1";
/// CurseForge 里 Minecraft 的游戏 id。
const GAME_ID: u32 = 432;
/// 搜索和文件列表的单页上限。
const MAX_PAGE_SIZE: u32 = 50;
/// 分页接口能取到的最大偏移量。
const MAX_INDEX: u32 = 10_000;
/// 一次指纹反查最多带多少个指纹。
const MAX_FINGERPRINTS: usize = 1000;
/// CurseForge 整合包项目的类别 id。
const MODPACK_CLASS_ID: u32 = 4471;
/// CurseForge 批量文件接口单次最多的文件 id 数。
const MAX_FILE_IDS: usize = 1000;
/// 文件哈希里的 SHA1。
const HASH_SHA1: u8 = 1;
/// 平台排序项：id 与中文展示名；第一项是默认排序。
const SORTS: [(&str, &str); 5] = [
    ("popularity", "热门"),
    ("featured", "精选"),
    ("updated", "最近更新"),
    ("name", "名称"),
    ("downloads", "下载量"),
];

/// 编译时嵌入的 CurseForge API key。
///
/// 构建时设置环境变量 `DMCL_CURSEFORGE_API_KEY`。未设置时仍可编译，只是不会注册
/// CurseForge。
pub(crate) const CURSEFORGE_API_KEY: Option<&str> = option_env!("DMCL_CURSEFORGE_API_KEY");

/// 取有效的 CurseForge API key：配置值（去掉首尾空白后非空）优先，否则回退到内置值。
pub fn effective_api_key(configured: Option<&str>) -> Option<&str> {
    configured
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .or(CURSEFORGE_API_KEY)
}

pub(crate) struct CurseForge {
    source: Source,
    api_key: String,
}

impl CurseForge {
    pub(crate) fn new(source: Source, api_key: impl Into<String>) -> Self {
        Self {
            source,
            api_key: api_key.into(),
        }
    }

    fn get_request(&self) -> Result<RequestOptions> {
        RequestOptions::default().with_header("x-api-key", &self.api_key)
    }

    async fn get<T>(&self, url: &str) -> Result<T>
    where
        T: serde::de::DeserializeOwned,
    {
        let request = self.get_request()?;
        self.source.fetch_json_with(url, &request).await
    }

    async fn post<T, B>(&self, url: &str, body: &B) -> Result<T>
    where
        T: serde::de::DeserializeOwned,
        B: Serialize,
    {
        let request = RequestOptions::post_json(body)?.with_header("x-api-key", &self.api_key)?;
        self.source.fetch_json_with(url, &request).await
    }

    async fn fetch_categories(&self, kind: ContentType) -> Result<Vec<Category>> {
        let categories: Envelope<Vec<WireCategory>> = self
            .get(&format!(
                "{BASE}/categories?gameId={GAME_ID}&classId={}",
                class_id(kind)
            ))
            .await?;
        Ok(categories.data.iter().map(category_tag).collect())
    }

    async fn file_page(
        &self,
        project: &str,
        filter: &VersionFilter,
        index: u32,
    ) -> Result<Page<WireFile>> {
        let mut params = vec![
            format!("index={index}"),
            format!("pageSize={MAX_PAGE_SIZE}"),
        ];
        if let Some(game_version) = &filter.game_version {
            params.push(format!("gameVersion={}", encode_component(game_version)));
        }
        if let Some(loader) = filter.loader.as_deref().and_then(loader_type) {
            params.push(format!("modLoaderType={loader}"));
        }
        self.get(&format!(
            "{BASE}/mods/{}/files?{}",
            encode_component(project),
            params.join("&")
        ))
        .await
    }
}

#[async_trait]
impl Provider for CurseForge {
    async fn search(&self, query: &SearchQuery) -> Result<SearchPage> {
        let mut params = vec![
            format!("gameId={GAME_ID}"),
            format!("classId={}", class_id(query.kind)),
            format!("index={}", query.offset.min(MAX_INDEX)),
            format!("pageSize={}", query.limit.clamp(1, MAX_PAGE_SIZE)),
            format!("sortField={}", sort_field(&query.sort)?),
            "sortOrder=desc".to_string(),
        ];
        if !query.text.is_empty() {
            params.push(format!("searchFilter={}", encode_component(&query.text)));
        }
        if let Some(game_version) = &query.game_version {
            params.push(format!("gameVersion={}", encode_component(game_version)));
            // CurseForge 要求加载器过滤必须和游戏版本一起用。
            if let Some(loader) = query.loader.as_deref().and_then(loader_type) {
                params.push(format!("modLoaderType={loader}"));
            }
        }
        if let Some(category) = query
            .category
            .as_deref()
            .and_then(|id| id.parse::<u32>().ok())
        {
            params.push(format!("categoryId={category}"));
        }

        let page: Page<WireMod> = self
            .get(&format!("{BASE}/mods/search?{}", params.join("&")))
            .await?;
        Ok(SearchPage {
            items: page.data.iter().filter_map(WireMod::to_summary).collect(),
            total: page
                .pagination
                .as_ref()
                .map(|pagination| pagination.total_count),
        })
    }

    async fn project_by_slug(
        &self,
        slug: &str,
        kind: ContentType,
    ) -> Result<Option<ProjectSummary>> {
        if non_empty_slug(slug).is_none() {
            return Ok(None);
        }
        let params = [
            format!("gameId={GAME_ID}"),
            format!("classId={}", class_id(kind)),
            format!("slug={}", encode_component(slug.trim())),
            "index=0".to_string(),
            "pageSize=10".to_string(),
        ];
        let page: Page<WireMod> = self
            .get(&format!("{BASE}/mods/search?{}", params.join("&")))
            .await?;
        Ok(page.data.iter().find_map(|provider| {
            provider
                .to_summary()
                .filter(|summary| summary.kind == kind && summary.slug == slug.trim())
        }))
    }

    async fn projects(&self, ids: &[String]) -> Result<Vec<ProjectSummary>> {
        let mut ids: Vec<u64> = ids.iter().filter_map(|id| id.parse().ok()).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        ids.sort_unstable();
        ids.dedup();
        let mods: Envelope<Vec<WireMod>> = self
            .post(&format!("{BASE}/mods"), &json!({ "modIds": ids }))
            .await?;
        Ok(mods.data.iter().filter_map(WireMod::to_summary).collect())
    }

    async fn game_versions(&self, project: &str) -> Result<Vec<String>> {
        let url = format!("{BASE}/mods/{}", encode_component(project));
        let mod_: Envelope<WireMod> = self.get(&url).await?;
        let versions: Vec<String> = mod_
            .data
            .latest_files_indexes
            .iter()
            .filter_map(|index| index.game_version.clone())
            .collect();
        Ok(dedup(versions))
    }

    async fn version_summaries(
        &self,
        project: &str,
        filter: &VersionFilter,
    ) -> Result<Vec<VersionSummary>> {
        let limit = filter.limit.max(1) as usize;
        let mut out = Vec::new();
        let mut index = 0u32;
        loop {
            let page = self.file_page(project, filter, index).await?;
            if page.data.is_empty() {
                break;
            }
            let fetched = page.data.len() as u32;
            for file in &page.data {
                let version = to_summary(file)?;
                if !matches_filter(&version, filter) {
                    continue;
                }
                out.push(version);
            }
            index += fetched;
            if out.len() >= limit || index >= MAX_INDEX || fetched < MAX_PAGE_SIZE {
                break;
            }
        }
        // 平台按发布时间从新到旧返回，这里再排一次，保证调用方看到的就是最新在前。
        out.sort_by(|a, b| b.published.cmp(&a.published).then_with(|| b.id.cmp(&a.id)));
        out.truncate(limit);
        Ok(out)
    }

    async fn latest_version(
        &self,
        project: &str,
        game_version: Option<&str>,
        loader: Option<&str>,
    ) -> Result<Option<VersionSummary>> {
        let filter = VersionFilter {
            game_version: game_version.map(str::to_string),
            loader: loader.map(str::to_string),
            channel: None,
            limit: u32::MAX,
        };
        let mut picker = LatestChannelPicker::default();
        let mut pages = Vec::new();
        let mut index = 0u32;
        loop {
            let page = self.file_page(project, &filter, index).await?;
            if page.data.is_empty() {
                break;
            }
            let fetched = page.data.len() as u32;
            for (file_index, file) in page.data.iter().enumerate() {
                let version = to_summary(file)?;
                if !matches_filter(&version, &filter) {
                    continue;
                }
                picker.push(version, (pages.len(), file_index));
            }
            pages.push(page);
            index += fetched;
            if index >= MAX_INDEX || fetched < MAX_PAGE_SIZE {
                break;
            }
        }
        let Some((summary, (page_index, file_index))) = picker.finish() else {
            return Ok(None);
        };
        let file = pages[page_index].data[file_index].clone();
        let detail_url = format!(
            "{BASE}/mods/{}/files/{}",
            encode_component(project),
            encode_component(&summary.id)
        );
        self.source
            .remember_json(&detail_url, &self.get_request()?, &Envelope { data: file })?;
        Ok(Some(summary))
    }

    async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion> {
        let url = format!(
            "{BASE}/mods/{}/files/{}",
            encode_component(project),
            encode_component(version_id)
        );
        let file: Envelope<WireFile> = self
            .get(&url)
            .await
            .with_context(|| format!("{project} 没有版本 {version_id}"))?;
        let version = to_version(&file.data)?;
        if version.project.id != project {
            bail!("版本 {version_id} 不属于项目 {project}");
        }
        Ok(version)
    }

    async fn versions(
        self: Arc<Self>,
        requests: &[(String, String)],
    ) -> Result<Vec<ProjectVersion>> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let mut file_ids: Vec<u64> = requests
            .iter()
            .filter_map(|(_, version_id)| version_id.parse().ok())
            .collect();
        file_ids.sort_unstable();
        file_ids.dedup();
        let mut found = HashMap::new();
        for chunk in file_ids.chunks(MAX_FILE_IDS) {
            let files: Envelope<Vec<WireFile>> = self
                .post(&format!("{BASE}/mods/files"), &json!({ "fileIds": chunk }))
                .await?;
            for file in &files.data {
                let version = to_version(file)?;
                found.insert(version.id.clone(), version);
            }
        }
        let mut out = Vec::with_capacity(requests.len());
        let mut missing = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (project_id, version_id) in requests {
            match found.get(version_id) {
                Some(version) if version.project.id == *project_id => {
                    if seen.insert((project_id.as_str(), version_id.as_str())) {
                        out.push(version.clone());
                    }
                }
                _ => missing.push(format!("{project_id}/{version_id}")),
            }
        }
        if !missing.is_empty() {
            bail!(
                "CurseForge 文件不存在或不属于对应项目：{}",
                missing.join("、")
            );
        }
        Ok(out)
    }

    fn download_headers(&self) -> Vec<(String, String)> {
        vec![("x-api-key".to_string(), self.api_key.clone())]
    }

    async fn modpack_icon(&self, _archive: &Path, name: &str) -> Result<Option<Vec<u8>>> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(None);
        }
        let params = [
            format!("gameId={GAME_ID}"),
            format!("classId={MODPACK_CLASS_ID}"),
            format!("searchFilter={}", encode_component(name)),
            "index=0".to_string(),
            "pageSize=10".to_string(),
            "sortField=2".to_string(),
            "sortOrder=desc".to_string(),
        ];
        let page: Page<WireMod> = self
            .get(&format!("{BASE}/mods/search?{}", params.join("&")))
            .await?;
        let Some(project) = page
            .data
            .iter()
            .find(|project| project.name.trim().eq_ignore_ascii_case(name))
        else {
            return Ok(None);
        };
        let Some(icon_url) = project
            .logo
            .as_ref()
            .and_then(|logo| logo.thumbnail_url.as_deref())
            .map(str::trim)
            .filter(|url| !url.is_empty())
        else {
            return Ok(None);
        };
        fetch_bytes_if_present(&self.source, icon_url).await
    }

    fn version_page_url(
        &self,
        project: &ProjectSummary,
        version: &VersionSummary,
    ) -> Option<String> {
        if project.page_url.is_empty() || version.id.is_empty() {
            return None;
        }
        Some(format!(
            "{}/files/{}",
            project.page_url.trim_end_matches('/'),
            version.id
        ))
    }

    async fn options(&self, kind: ContentType) -> Result<ProviderOptions> {
        let categories = self.fetch_categories(kind).await?;
        let loaders = if kind.uses_loader() {
            let ids: &[&str] = if kind == ContentType::Modpack {
                &["forge", "fabric", "quilt", "neoforge"]
            } else {
                &["forge", "fabric", "quilt", "neoforge", "liteloader"]
            };
            ids.iter().map(|id| loader_tag(id)).collect()
        } else {
            Vec::new()
        };
        Ok(ProviderOptions {
            categories,
            loaders,
            sorts: SORTS
                .iter()
                .map(|(id, name)| SortTag::new(*id, *name))
                .collect(),
        })
    }
}

#[async_trait]
impl Identifier for CurseForge {
    async fn identify(&self, paths: &[PathBuf]) -> Result<HashMap<PathBuf, IdentifiedVersion>> {
        let groups = fingerprint_groups(paths).await;
        let mut fingerprints: Vec<u32> = groups
            .keys()
            .filter_map(|hash| u32::from_str_radix(hash, 16).ok())
            .collect();
        fingerprints.sort_unstable();

        let mut out = HashMap::new();
        for chunk in fingerprints.chunks(MAX_FINGERPRINTS) {
            let found: Envelope<WireFingerprints> = self
                .post(
                    &format!("{BASE}/fingerprints"),
                    &json!({ "fingerprints": chunk }),
                )
                .await?;
            for hit in &found.data.exact_matches {
                let Some(matched) = fingerprint_match(hit) else {
                    continue;
                };
                if let Some(paths) = groups.get(&matched.0) {
                    for path in paths {
                        out.insert(path.clone(), matched.1.clone());
                    }
                }
            }
        }
        Ok(out)
    }
}

/// Murmur2 指纹 → 路径列表；内容相同的多个文件都会保留。
async fn fingerprint_groups(files: &[PathBuf]) -> HashMap<String, Vec<PathBuf>> {
    let files = files.to_vec();
    tokio::task::spawn_blocking(move || {
        let mut out: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let paired: Vec<(PathBuf, Result<String>)> = crate::local::parallel_map(files, |path| {
            let fingerprint = cached_fingerprint(&path);
            (path, fingerprint)
        });
        for (path, fingerprint) in paired {
            if let Ok(fingerprint) = fingerprint {
                out.entry(fingerprint).or_default().push(path);
            }
        }
        out
    })
    .await
    .unwrap_or_else(|err| {
        eprintln!("计算 CurseForge 文件指纹的后台任务失败：{err}");
        HashMap::new()
    })
}

/// 取带缓存的 CurseForge 文件指纹（十六进制）。
///
/// 缓存种类名带上平台前缀：这里不是通用 Murmur2，而是去掉空白字节、seed=1 的 CurseForge
/// 指纹变体。
fn cached_fingerprint(path: &Path) -> Result<String> {
    dmcl_cache::FILE_HASH_CACHE.cached_digest(path, "curseforge-fingerprint", fingerprint_hex)
}

/// CurseForge 使用的 Murmur2 指纹（十六进制）。
fn fingerprint_hex(path: &Path) -> Result<String> {
    Ok(format!("{:08x}", fingerprint_in(path)?))
}

/// 读两遍文件：第一遍数去掉空白后的长度，第二遍才真正计算。
///
/// Murmur2 的初值依赖总长度，而指纹要先去掉空白字节，无法边读边确定；两遍流式读取
/// 比把整个文件读进内存更稳妥。
fn fingerprint_in(path: &Path) -> Result<u32> {
    let length = filtered_length(path)?;
    let mut hasher = Murmur2::new(length);
    let mut file =
        std::fs::File::open(path).with_context(|| format!("无法打开 {}", path.display()))?;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finish())
}

fn filtered_length(path: &Path) -> Result<u32> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("无法打开 {}", path.display()))?;
    let mut buffer = vec![0u8; 64 * 1024];
    let mut length = 0u32;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        length += buffer[..read]
            .iter()
            .filter(|byte| !is_whitespace(**byte))
            .count() as u32;
    }
    Ok(length)
}

/// CurseForge 指纹会跳过这几种空白字节。
fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\r' | b' ')
}

/// 流式的 MurmurHash2；长度在构造时确定。
struct Murmur2 {
    hash: u32,
    block: [u8; 4],
    filled: usize,
}

impl Murmur2 {
    const M: u32 = 0x5bd1_e995;
    const R: u32 = 24;

    fn new(length: u32) -> Self {
        Self {
            hash: 1 ^ length,
            block: [0; 4],
            filled: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        for byte in data.iter().copied().filter(|byte| !is_whitespace(*byte)) {
            self.block[self.filled] = byte;
            self.filled += 1;
            if self.filled == 4 {
                let block = u32::from_le_bytes(self.block);
                self.mix(block);
                self.filled = 0;
            }
        }
    }

    fn mix(&mut self, mut value: u32) {
        value = value.wrapping_mul(Self::M);
        value ^= value >> Self::R;
        value = value.wrapping_mul(Self::M);
        self.hash = self.hash.wrapping_mul(Self::M) ^ value;
    }

    fn finish(mut self) -> u32 {
        match self.filled {
            3 => {
                self.hash ^= (self.block[2] as u32) << 16;
                self.hash ^= (self.block[1] as u32) << 8;
                self.hash ^= self.block[0] as u32;
                self.hash = self.hash.wrapping_mul(Self::M);
            }
            2 => {
                self.hash ^= (self.block[1] as u32) << 8;
                self.hash ^= self.block[0] as u32;
                self.hash = self.hash.wrapping_mul(Self::M);
            }
            1 => {
                self.hash ^= self.block[0] as u32;
                self.hash = self.hash.wrapping_mul(Self::M);
            }
            _ => {}
        }

        self.hash ^= self.hash >> 13;
        self.hash = self.hash.wrapping_mul(Self::M);
        self.hash ^= self.hash >> 15;
        self.hash
    }
}

fn category_tag(category: &WireCategory) -> Category {
    let name = category_display_name(&category.name)
        .unwrap_or(&category.name)
        .to_string();
    Category::new(category.id.to_string(), name)
}

/// CurseForge 类别名到中文展示名的映射（provider 内部实现）；未知类别保留接口原文。
fn category_display_name(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        // 模组类别
        "world gen" => "世界生成",
        "biomes" => "生物群系",
        "ores and resources" => "矿物与资源",
        "structures" => "结构",
        "dimensions" => "维度",
        "mobs" => "生物",
        "technology" => "科技",
        "processing" => "加工",
        "player transport" => "玩家运输",
        "energy, fluid, and item transport" => "能量、流体与物品运输",
        "farming" => "农业",
        "energy" => "能源",
        "genetics" => "基因",
        "magic" => "魔法",
        "storage" => "存储",
        "adventure and rpg" => "冒险与角色扮演",
        "map and information" => "地图与信息",
        "cosmetic" => "装饰外观",
        "addons" => "附加组件",
        "thermal expansion" => "热力膨胀",
        "tinker's construct" => "匠魂",
        "industrial craft" => "工业时代",
        "thaumcraft" => "神秘时代",
        "buildcraft" => "建筑工艺",
        "forestry" => "林业",
        "armor, tools, and weapons" => "盔甲、工具与武器",
        "server utility" => "服务器实用",
        "food" => "食物",
        "blood magic" => "血魔法",
        "applied energistics 2" => "应用能源 2",
        "redstone" => "红石",
        "twitch integration" => "Twitch 集成",
        "automation" => "自动化",
        "mcreator" => "MCreator",
        "utility & qol" => "实用与体验优化",
        "galacticraft" => "星系",
        "education" => "教育",
        "kubejs" => "KubeJS",
        "skyblock" => "空岛",
        "performance" => "性能",
        "bug fixes" => "错误修复",
        "integrated dynamics" => "集成动力",
        "twilight forest" => "暮色森林",
        "modjam 2025" => "ModJam 2025",
        "creativemode" => "创造模式",
        "refined storage" => "精致存储",
        "farmer's delight" => "农夫乐事",
        "horror" => "恐怖",
        "crafttweaker" => "CraftTweaker",
        "create" => "机械动力",
        "api and library" => "API 与前置库",
        "miscellaneous" => "杂项",
        "optimization" => "优化",
        // 光影类别
        "realistic" => "写实",
        "fantasy" => "奇幻",
        "vanilla" => "原版",
        // 资源包常见类别（分辨率保留原样）
        "16x" => "16x",
        "32x" => "32x",
        "64x" => "64x",
        "128x" => "128x",
        "256x+" => "256x+",
        "512x+" => "512x+",
        "cartoon" => "卡通",
        "simplistic" => "简约",
        "themed" => "主题",
        "modern" => "现代",
        "medieval" => "中世纪",
        "cute" => "可爱",
        "mod support" => "模组支持",
        "audio" => "音频",
        "gui" => "界面",
        "items" => "物品",
        "blocks" => "方块",
        "environment" => "环境",
        "entities" => "实体",
        "fonts" => "字体",
        "models" => "模型",
        "utility" => "实用",
        "tweaks" => "调整",
        "decoration" => "装饰",
        "traditional" => "传统",
        "minimalistic" => "极简",
        // 整合包类别（冒险与角色扮演 / 魔法 / 优化 / 空岛 / 科技等与模组共用）
        "adventure" => "冒险",
        "challenging" => "挑战",
        "combat" => "战斗",
        "exploration" => "探索",
        "extra large" => "超大型",
        "hardcore" => "硬核",
        "kitchen sink" => "综合",
        "lightweight" => "轻量",
        "map based" => "地图",
        "mini game" => "小游戏",
        "multiplayer" => "多人",
        "quests" => "任务",
        "sci-fi" => "科幻",
        "vanilla+" => "原版增强",
        _ => return None,
    })
}

fn class_id(kind: ContentType) -> u32 {
    match kind {
        ContentType::Mod => 6,
        ContentType::ResourcePack => 12,
        ContentType::ShaderPack => 6552,
        ContentType::Modpack => MODPACK_CLASS_ID,
    }
}

fn content_type(class_id: u32) -> Option<ContentType> {
    match class_id {
        6 => Some(ContentType::Mod),
        12 => Some(ContentType::ResourcePack),
        6552 => Some(ContentType::ShaderPack),
        MODPACK_CLASS_ID => Some(ContentType::Modpack),
        _ => None,
    }
}

fn non_empty_slug(slug: &str) -> Option<&str> {
    let slug = slug.trim();
    (!slug.is_empty()).then_some(slug)
}

fn page_url(kind: ContentType, slug: &str) -> String {
    let section = match kind {
        ContentType::Mod => "mc-mods",
        ContentType::ResourcePack => "texture-packs",
        ContentType::ShaderPack => "shaders",
        ContentType::Modpack => "modpacks",
    };
    format!("https://www.curseforge.com/minecraft/{section}/{slug}")
}

fn sort_field(sort: &str) -> Result<u32> {
    match sort {
        "featured" => Ok(1),
        "" | "popularity" => Ok(2),
        "updated" => Ok(3),
        "name" => Ok(4),
        "downloads" => Ok(6),
        other => bail!("不支持的排序：{other}"),
    }
}

fn channel(release_type: u8) -> Channel {
    match release_type {
        2 => Channel::Beta,
        3 => Channel::Alpha,
        _ => Channel::Release,
    }
}

fn relation_kind(relation_type: u8) -> Option<RelationKind> {
    match relation_type {
        // EmbeddedLibrary / Include：随文件提供，不单独安装。
        1 | 6 => Some(RelationKind::Bundled),
        2 => Some(RelationKind::Optional),
        3 => Some(RelationKind::Required),
        5 => Some(RelationKind::Incompatible),
        // 4 = Tool，不参与安装；未知值同样跳过。
        _ => None,
    }
}

/// CF 的 `modLoaderType`；CF 不支持的加载器 id 返回 `None`。
fn loader_type(loader: &str) -> Option<u32> {
    match loader.to_ascii_lowercase().as_str() {
        "forge" => Some(1),
        "liteloader" => Some(3),
        "fabric" => Some(4),
        "quilt" => Some(5),
        "neoforge" => Some(6),
        _ => None,
    }
}

fn loader_from_type(value: u32) -> Option<&'static str> {
    match value {
        1 => Some("forge"),
        3 => Some("liteloader"),
        4 => Some("fabric"),
        5 => Some("quilt"),
        6 => Some("neoforge"),
        _ => None,
    }
}

/// CurseForge 加载器名 / id 的展示名映射；id 统一小写，未知值回退为原 id。
fn loader_tag(id: &str) -> LoaderTag {
    let id = id.to_ascii_lowercase();
    let name = match id.as_str() {
        "forge" => "Forge",
        "fabric" => "Fabric",
        "quilt" => "Quilt",
        "neoforge" => "NeoForge",
        "liteloader" => "LiteLoader",
        "rift" => "Rift",
        _ => return LoaderTag::new(id.clone(), id),
    };
    LoaderTag::new(id, name)
}

/// `gameVersions` 里的加载器名字，统一转成小写加载器 id。
fn loader_from_name(value: &str) -> Option<&'static str> {
    match value.to_ascii_lowercase().as_str() {
        "fabric" => Some("fabric"),
        "quilt" => Some("quilt"),
        "forge" => Some("forge"),
        "neoforge" => Some("neoforge"),
        "liteloader" => Some("liteloader"),
        "rift" => Some("rift"),
        _ => None,
    }
}

/// 把 `gameVersions` 拆成游戏版本与加载器 id：CF 把两者混在同一个数组里。
fn split_game_versions(values: Vec<String>) -> (Vec<String>, Vec<LoaderTag>) {
    let mut game_versions = Vec::new();
    let mut loaders = Vec::new();
    for value in values {
        match loader_from_name(&value) {
            Some(loader) => loaders.push(loader_tag(loader)),
            None => game_versions.push(value),
        }
    }
    (game_versions, loaders)
}

/// 平台的 version 列表已经按游戏版本和加载器筛过，这里再补渠道等本地条件。
fn matches_filter(version: &VersionSummary, filter: &VersionFilter) -> bool {
    if filter
        .channel
        .is_some_and(|allowed| version.channel > allowed)
    {
        return false;
    }
    if let Some(wanted) = &filter.game_version
        && !version.game_versions.is_empty()
        && !version.game_versions.iter().any(|value| value == wanted)
    {
        return false;
    }
    if let Some(wanted) = &filter.loader
        && !version.loaders.is_empty()
        && !version
            .loaders
            .iter()
            .any(|loader| loader.id.eq_ignore_ascii_case(wanted))
    {
        return false;
    }
    true
}

/// 平台显示名可能为空，回退到文件名；仅用于展示，不作为版本号。
fn display_name(wire: &WireFile) -> String {
    if wire.display_name.is_empty() {
        wire.file_name.clone()
    } else {
        wire.display_name.clone()
    }
}

/// 指纹反查会返回已下架项目的文件，这类匹配不能用于识别和升级。
fn fingerprint_match(hit: &WireFingerprintMatch) -> Option<(String, IdentifiedVersion)> {
    if !hit.file.is_available {
        return None;
    }
    Some((
        format!("{:08x}", hit.file.file_fingerprint),
        identified(&hit.file),
    ))
}

/// 识别只需要项目归属、文件 id 与可选的版本号；CurseForge 没有独立版本号，不回退文件名。
fn identified(wire: &WireFile) -> IdentifiedVersion {
    IdentifiedVersion {
        project: ProjectRef::new(ProviderId::CurseForge, wire.mod_id.to_string()),
        id: wire.id.to_string(),
        version: None,
    }
}

fn to_summary(wire: &WireFile) -> Result<VersionSummary> {
    let published = wire
        .file_date
        .as_deref()
        .with_context(|| format!("版本 {} 缺少发布时间", wire.id))
        .and_then(|value| {
            OffsetDateTime::parse(value, &Rfc3339)
                .with_context(|| format!("无法解析版本 {} 的发布时间 {value}", wire.id))
        })?;
    let display_name = display_name(wire);
    let (game_versions, loaders) = split_game_versions(wire.game_versions.clone());
    let sha1 = wire
        .hashes
        .iter()
        .find(|hash| hash.algo == HASH_SHA1)
        .map(|hash| hash.value.clone());
    let files = vec![PackageFile {
        filename: wire.file_name.clone(),
        url: file_download_url(wire),
        primary: true,
        size: wire.file_length,
        sha1,
        sha512: None,
    }];

    Ok(VersionSummary {
        project: ProjectRef::new(ProviderId::CurseForge, wire.mod_id.to_string()),
        id: wire.id.to_string(),
        version: None,
        display_name,
        channel: channel(wire.release_type),
        published,
        game_versions,
        loaders,
        files,
    })
}

/// CurseForge 文件下载地址：API 不给 `downloadUrl` 时按文件 id 与文件名回退到 CDN。
fn file_download_url(wire: &WireFile) -> Option<String> {
    if let Some(url) = wire
        .download_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        return Some(url.to_string());
    }
    Some(format!(
        "https://edge.forgecdn.net/files/{}/{}/{}",
        wire.id / 1000,
        wire.id % 1000,
        encode_component(&wire.file_name)
    ))
}

fn to_version(wire: &WireFile) -> Result<ProjectVersion> {
    let relations = wire
        .dependencies
        .iter()
        .filter_map(|dependency| {
            Some(Relation {
                project: ProjectRef::new(ProviderId::CurseForge, dependency.mod_id.to_string()),
                version: None,
                kind: relation_kind(dependency.relation_type)?,
            })
        })
        .collect();
    Ok(to_summary(wire)?.with_relations(relations))
}

#[derive(Deserialize, Serialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
struct Page<T> {
    data: Vec<T>,
    #[serde(default)]
    pagination: Option<WirePagination>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePagination {
    #[serde(default)]
    total_count: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireMod {
    id: u64,
    name: String,
    slug: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    class_id: Option<u32>,
    #[serde(default)]
    download_count: u64,
    #[serde(default)]
    categories: Vec<WireCategory>,
    #[serde(default)]
    latest_files_indexes: Vec<WireFileIndex>,
    #[serde(default)]
    logo: Option<WireAsset>,
}

impl WireMod {
    fn to_summary(&self) -> Option<ProjectSummary> {
        let kind = content_type(self.class_id?)?;
        let slug = non_empty_slug(&self.slug)?;
        let page_url = page_url(kind, slug);
        let categories = dedup(self.categories.iter().map(category_tag).collect());
        let loaders = dedup(
            self.latest_files_indexes
                .iter()
                .filter_map(|index| index.mod_loader)
                .filter_map(loader_from_type)
                .map(loader_tag)
                .collect(),
        );
        Some(ProjectSummary {
            project: ProjectRef::new(ProviderId::CurseForge, self.id.to_string()),
            slug: slug.to_string(),
            page_url,
            name: self.name.clone(),
            description: self.summary.clone(),
            categories,
            loaders,
            icon_url: self
                .logo
                .as_ref()
                .and_then(|logo| logo.thumbnail_url.clone()),
            kind,
            downloads: self.download_count,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireFileIndex {
    #[serde(default)]
    game_version: Option<String>,
    #[serde(default)]
    mod_loader: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireAsset {
    #[serde(default)]
    thumbnail_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCategory {
    id: u32,
    name: String,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct WireFile {
    id: u64,
    mod_id: u64,
    is_available: bool,
    #[serde(default)]
    display_name: String,
    file_name: String,
    #[serde(default)]
    release_type: u8,
    #[serde(default)]
    file_date: Option<String>,
    #[serde(default)]
    file_length: u64,
    #[serde(default)]
    download_url: Option<String>,
    /// 文件 Murmur2 指纹；`exactMatches[].id` 是项目 id，不是指纹。
    #[serde(default)]
    file_fingerprint: u32,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    hashes: Vec<WireHash>,
    #[serde(default)]
    dependencies: Vec<WireDependency>,
}

#[derive(Deserialize, Serialize, Clone)]
struct WireHash {
    value: String,
    algo: u8,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct WireDependency {
    mod_id: u64,
    relation_type: u8,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireFingerprints {
    #[serde(default)]
    exact_matches: Vec<WireFingerprintMatch>,
}

#[derive(Deserialize)]
struct WireFingerprintMatch {
    file: WireFile,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire_file() -> WireFile {
        WireFile {
            id: 42,
            mod_id: 7,
            is_available: true,
            display_name: "1.0.0".to_string(),
            file_name: "example-1.0.0.jar".to_string(),
            release_type: 2,
            file_date: Some("2024-05-01T00:00:00Z".to_string()),
            file_length: 123,
            download_url: Some("https://example.com/example.jar".to_string()),
            file_fingerprint: 0x80b2_5095,
            game_versions: vec!["1.20.1".to_string(), "Fabric".to_string()],
            hashes: vec![
                WireHash {
                    value: "md5".to_string(),
                    algo: 2,
                },
                WireHash {
                    value: "aa".to_string(),
                    algo: 1,
                },
            ],
            dependencies: vec![WireDependency {
                mod_id: 9,
                relation_type: 3,
            }],
        }
    }

    #[test]
    fn summaries_require_a_non_empty_slug() {
        let blank: WireMod =
            serde_json::from_str(r#"{"id":7,"name":"Example","slug":"  ","classId":6}"#).unwrap();
        assert!(blank.to_summary().is_none());
        let valid: WireMod =
            serde_json::from_str(r#"{"id":7,"name":"Example","slug":" example ","classId":6}"#)
                .unwrap();
        assert_eq!(valid.to_summary().unwrap().slug, "example");
    }

    #[test]
    fn file_becomes_a_version_with_split_game_versions() {
        let version = to_version(&wire_file()).unwrap();

        assert_eq!(version.project.id, "7");
        assert_eq!(version.id, "42");
        assert_eq!(version.display_name, "1.0.0");
        assert_eq!(version.channel, Channel::Beta);
        assert_eq!(version.game_versions, ["1.20.1"]);
        assert_eq!(version.loaders, [LoaderTag::new("fabric", "Fabric")]);
        assert_eq!(version.relations[0].project.id, "9");
        assert_eq!(version.relations[0].kind, RelationKind::Required);
        assert_eq!(version.primary_file().unwrap().sha1.as_deref(), Some("aa"));
    }

    #[test]
    fn files_without_download_url_fall_back_to_the_cdn() {
        let mut wire = wire_file();
        wire.id = 4_436_467;
        wire.file_name = "SRParasites-1.12.2v1.9.11.jar".to_string();
        wire.download_url = None;
        let version = to_summary(&wire).unwrap();
        assert_eq!(
            version.primary_file().unwrap().url.as_deref(),
            Some("https://edge.forgecdn.net/files/4436/467/SRParasites-1.12.2v1.9.11.jar")
        );

        wire.id = 42;
        wire.file_name = "a b.jar".to_string();
        wire.download_url = Some("  ".to_string());
        let version = to_summary(&wire).unwrap();
        assert_eq!(
            version.primary_file().unwrap().url.as_deref(),
            Some("https://edge.forgecdn.net/files/0/42/a%20b.jar")
        );
    }

    #[test]
    fn fingerprint_match_uses_file_fingerprint_instead_of_mod_id() {
        let found: Envelope<WireFingerprints> = serde_json::from_str(
            r#"{"data":{"exactMatches":[{"id":227639,"file":{"id":7797302,"modId":227639,"isAvailable":true,"fileName":"twilightforest.jar","fileFingerprint":2159169685}}]}}"#,
        )
        .unwrap();
        let hit = found.data.exact_matches.first().unwrap();
        let matched = fingerprint_match(hit).unwrap();
        assert_eq!(matched.0, "80b25095");
        assert_eq!(matched.1.project.id, "227639");
    }

    #[test]
    fn fingerprint_match_skips_unavailable_files() {
        let found: Envelope<WireFingerprints> = serde_json::from_str(
            r#"{"data":{"exactMatches":[{"id":737449,"file":{"id":4178295,"modId":737449,"isAvailable":false,"fileName":"OptiFine_1.8.9_HD_U_M5.jar","fileFingerprint":2062432763}}]}}"#,
        )
        .unwrap();
        assert!(fingerprint_match(found.data.exact_matches.first().unwrap()).is_none());
    }

    #[test]
    fn download_headers_carry_the_api_key() {
        let source = dmcl_mirror::Source::new(
            dmcl_mirror::FetchOptions::default(),
            dmcl_mirror::MirrorSet::new(Vec::new()),
            dmcl_mirror::MirrorPolicy::OfficialOnly,
        );
        let provider = CurseForge::new(source, "secret");
        assert_eq!(
            provider.download_headers(),
            vec![("x-api-key".to_string(), "secret".to_string())]
        );
    }

    #[test]
    fn identification_ignores_dependencies_and_publish_date() {
        let mut wire = wire_file();
        wire.file_date = None;

        let identified = identified(&wire);

        assert_eq!(identified.project.id, "7");
        assert_eq!(identified.id, "42");
        assert_eq!(identified.version, None);
    }

    #[test]
    fn version_list_summary_keeps_display_fields() {
        let version = to_summary(&wire_file()).unwrap();
        assert_eq!(version.id, "42");
        assert_eq!(version.version, None);
        assert_eq!(version.display_name, "1.0.0");
        assert_eq!(
            version.primary_file().unwrap().filename,
            "example-1.0.0.jar"
        );
    }

    #[test]
    fn summary_collects_categories_and_loaders() {
        let summary = WireMod {
            id: 7,
            name: "Sodium".to_string(),
            slug: "sodium".to_string(),
            summary: String::new(),
            class_id: Some(6),
            download_count: 1,
            categories: vec![
                WireCategory {
                    id: 1,
                    name: "Optimization".to_string(),
                },
                WireCategory {
                    id: 1,
                    name: "Optimization".to_string(),
                },
            ],
            latest_files_indexes: vec![
                WireFileIndex {
                    game_version: Some("1.20.1".to_string()),
                    mod_loader: Some(4),
                },
                WireFileIndex {
                    game_version: Some("1.20.1".to_string()),
                    mod_loader: Some(6),
                },
                WireFileIndex {
                    game_version: Some("1.19.2".to_string()),
                    mod_loader: Some(99),
                },
            ],
            logo: None,
        }
        .to_summary()
        .unwrap();

        assert_eq!(summary.categories, [Category::new("1", "优化")]);
        assert_eq!(
            summary.loaders,
            [
                LoaderTag::new("fabric", "Fabric"),
                LoaderTag::new("neoforge", "NeoForge")
            ]
        );
    }

    #[test]
    fn sort_options_map_to_curseforge_fields() {
        for (id, _) in SORTS {
            assert!(sort_field(id).is_ok(), "{id}");
        }
        assert!(sort_field("relevance").is_err());
    }

    #[test]
    fn loaders_map_to_mod_loader_types() {
        assert_eq!(loader_type("fabric"), Some(4));
        assert_eq!(loader_type("neoforge"), Some(6));
        assert_eq!(loader_type("rift"), None);
        assert_eq!(loader_from_type(40), None);
        assert_eq!(loader_from_name("NeoForge"), Some("neoforge"));
        assert_eq!(loader_from_name("4"), None);
    }

    #[test]
    fn file_index_reads_mod_loader_field() {
        let index: WireFileIndex =
            serde_json::from_str(r#"{"gameVersion":"1.21.1","modLoader":6}"#).unwrap();
        assert_eq!(index.game_version.as_deref(), Some("1.21.1"));
        assert_eq!(index.mod_loader, Some(6));
    }

    #[test]
    fn configured_api_key_overrides_embedded_key_and_blank_falls_back() {
        assert_eq!(effective_api_key(Some("  custom  ")), Some("custom"));
        assert_eq!(effective_api_key(Some("   ")), CURSEFORGE_API_KEY);
        assert_eq!(effective_api_key(None), CURSEFORGE_API_KEY);
    }

    #[test]
    fn class_ids_round_trip() {
        for kind in [
            ContentType::Mod,
            ContentType::ResourcePack,
            ContentType::ShaderPack,
            ContentType::Modpack,
        ] {
            assert_eq!(content_type(class_id(kind)), Some(kind));
        }
        assert_eq!(content_type(4471), Some(ContentType::Modpack));
        assert_eq!(content_type(9999), None);
    }
    #[test]
    fn murmur2_matches_the_reference_implementation() {
        // 参考值由 MurmurHash2 的参考 C 实现（seed 1）算出；输入已去掉空白。
        assert_eq!(fingerprint_of(b""), 0x5bd1_5e36);
        assert_eq!(fingerprint_of(b"a"), 0x2550_b18c);
        assert_eq!(fingerprint_of(b"abc"), 0x60a4_fcc1);
        assert_eq!(fingerprint_of(b"abcd"), 0xc93f_7a16);
        assert_eq!(fingerprint_of(b"helloworld"), 0xa85c_bded);
    }

    #[test]
    fn fingerprint_ignores_whitespace_bytes() {
        assert_eq!(fingerprint_of(b"a b\tc\nd\re"), fingerprint_of(b"abcde"));
    }

    fn fingerprint_of(data: &[u8]) -> u32 {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "dmcl-content-fingerprint-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, data).unwrap();
        let fingerprint = fingerprint_in(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        fingerprint
    }
}
