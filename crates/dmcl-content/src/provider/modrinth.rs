//! Modrinth API。
//!
//! 只暴露统一的 [`Provider`] 语义；分页、facet 语法、版本级依赖的归一都在这里完成。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use dmcl_mirror::{HttpStatusError, RequestOptions, Source};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{
    Category, Identifier, LatestChannelPicker, Provider, ProviderOptions, SearchPage, SearchQuery,
    VersionFilter, dedup, encode_component, fetch_bytes_if_present, json_array, non_empty_version,
};
use crate::model::{
    Channel, ContentType, IdentifiedVersion, LoaderTag, PackageFile, ProjectRef, ProjectSummary,
    ProjectVersion, ProviderId, Relation, RelationKind, SortTag, VersionSummary,
};

const BASE: &str = "https://api.modrinth.com/v2";
/// Modrinth 单页最多返回 100 条。
const MAX_LIMIT: u32 = 100;
/// 批量版本查询单次最多的版本 id 数，避免 URL 过长。
const MAX_VERSION_IDS: usize = 100;
/// 平台排序项：id 与中文展示名；第一项是默认排序。
const SORTS: [(&str, &str); 4] = [
    ("relevance", "相关度"),
    ("downloads", "下载量"),
    ("updated", "最近更新"),
    ("newest", "最新发布"),
];

pub(crate) struct Modrinth {
    source: Source,
}

impl Modrinth {
    pub(crate) fn new(source: Source) -> Self {
        Self { source }
    }

    async fn fetch_versions(
        &self,
        project: &str,
        filter: &VersionFilter,
    ) -> Result<Vec<WireVersion>> {
        let mut params = Vec::new();
        if let Some(game_version) = &filter.game_version {
            let values = json_array(std::slice::from_ref(game_version));
            params.push(format!("game_versions={}", encode_component(&values)));
        }
        if let Some(loader) = &filter.loader {
            let values = json_array(std::slice::from_ref(loader));
            params.push(format!("loaders={}", encode_component(&values)));
        }
        let mut url = format!("{BASE}/project/{}/version", encode_component(project));
        if !params.is_empty() {
            url.push('?');
            url.push_str(&params.join("&"));
        }
        let mut versions: Vec<WireVersion> = self
            .source
            .fetch_json_with(&url, &RequestOptions::default())
            .await?;
        // 平台通常按发布时间从新到旧返回，但不保证；本地再排一次，和 CurseForge 一致。
        versions.sort_by(|left, right| {
            right
                .date_published
                .cmp(&left.date_published)
                .then_with(|| right.id.cmp(&left.id))
        });
        Ok(versions)
    }

    async fn fetch_categories(&self, kind: ContentType) -> Result<Vec<Category>> {
        let url = format!("{BASE}/tag/category");
        let tags: Vec<WireCategory> = self
            .source
            .fetch_json_with(&url, &RequestOptions::default())
            .await?;
        Ok(tags
            .iter()
            .filter(|tag| tag.project_type == project_type(kind))
            .map(|tag| {
                let name = category_name(&tag.name).unwrap_or(&tag.name).to_string();
                Category::new(tag.name.clone(), name)
            })
            .collect())
    }

    async fn fetch_loaders(&self, kind: ContentType) -> Result<Vec<LoaderTag>> {
        let url = format!("{BASE}/tag/loader");
        let tags: Vec<WireLoader> = self
            .source
            .fetch_json_with(&url, &RequestOptions::default())
            .await?;
        Ok(tags
            .iter()
            .filter(|tag| {
                tag.supported_project_types
                    .iter()
                    .any(|value| value == project_type(kind))
            })
            .map(|tag| loader_tag(&tag.name))
            .collect())
    }

    /// 用 `/v2/versions?ids=` 批量查询版本原始数据；按批分块避免 URL 过长。
    async fn fetch_versions_by_ids(&self, ids: &[String]) -> Result<Vec<WireVersion>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(MAX_VERSION_IDS) {
            let url = format!(
                "{BASE}/versions?ids={}",
                encode_component(&json_array(chunk))
            );
            let versions: Vec<WireVersion> = self
                .source
                .fetch_json_with(&url, &RequestOptions::default())
                .await?;
            out.extend(versions);
        }
        Ok(out)
    }

    /// 用 `/v2/versions?ids=` 批量补出只有版本 id 的依赖所属项目。
    async fn versions_by_id(&self, ids: &BTreeSet<String>) -> Result<BTreeMap<String, String>> {
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ids: Vec<_> = ids.iter().cloned().collect();
        let versions = self.fetch_versions_by_ids(&ids).await?;
        Ok(versions
            .iter()
            .map(|version| (version.id.clone(), version.project_id.clone()))
            .collect())
    }

    async fn relations(&self, dependencies: &[WireDependency]) -> Result<Vec<Relation>> {
        let missing: BTreeSet<String> = dependencies
            .iter()
            .filter(|dependency| dependency.project_id.is_none())
            .filter_map(|dependency| dependency.version_id.clone())
            .collect();
        let lookup = self.versions_by_id(&missing).await?;

        Ok(dependencies
            .iter()
            .filter_map(|dependency| {
                let kind = relation_kind(&dependency.dependency_type)?;
                let project_id = dependency
                    .project_id
                    .clone()
                    .or_else(|| Some(lookup.get(dependency.version_id.as_ref()?)?.clone()))?;
                Some(Relation {
                    project: ProjectRef::new(ProviderId::Modrinth, project_id),
                    version: dependency.version_id.clone(),
                    kind,
                })
            })
            .collect())
    }

    async fn convert_version(&self, wire: &WireVersion) -> Result<ProjectVersion> {
        let relations = self.relations(&wire.dependencies).await?;
        Ok(to_summary(wire)?.with_relations(relations))
    }
}

fn to_summary(wire: &WireVersion) -> Result<VersionSummary> {
    let published = wire
        .date_published
        .as_deref()
        .with_context(|| format!("版本 {} 缺少发布时间", wire.id))
        .and_then(|value| {
            OffsetDateTime::parse(value, &Rfc3339)
                .with_context(|| format!("无法解析版本 {} 的发布时间 {value}", wire.id))
        })?;
    let display_name = if wire.name.trim().is_empty() {
        wire.version_number.clone()
    } else {
        wire.name.clone()
    };
    Ok(VersionSummary {
        project: ProjectRef::new(ProviderId::Modrinth, wire.project_id.clone()),
        id: wire.id.clone(),
        version: non_empty_version(wire.version_number.clone()),
        display_name,
        channel: channel(&wire.version_type),
        published,
        game_versions: wire.game_versions.clone(),
        loaders: dedup(
            wire.loaders
                .iter()
                .map(|loader| loader_tag(loader))
                .collect(),
        ),
        files: wire.files.iter().cloned().map(PackageFile::from).collect(),
    })
}

/// Modrinth 加载器标签的展示名映射；id 统一小写，未知加载器回退为原 id。
fn loader_tag(id: &str) -> LoaderTag {
    let id = id.to_ascii_lowercase();
    let name = match id.as_str() {
        "fabric" => "Fabric",
        "quilt" => "Quilt",
        "forge" => "Forge",
        "neoforge" => "NeoForge",
        "liteloader" => "LiteLoader",
        "rift" => "Rift",
        "babric" => "Babric",
        "bta-babric" => "BTA Fabric",
        "bukkit" => "Bukkit",
        "bungeecord" => "BungeeCord",
        "canvas" => "Canvas",
        "datapack" => "Datapack",
        "folia" => "Folia",
        "geyser" => "Geyser",
        "iris" => "Iris",
        "java-agent" => "Java Agent",
        "legacy-fabric" => "Legacy Fabric",
        "minecraft" => "Minecraft",
        "modloader" => "ModLoader",
        "nilloader" => "NilLoader",
        "optifine" => "OptiFine",
        "ornithe" => "Ornithe",
        "paper" => "Paper",
        "purpur" => "Purpur",
        "spigot" => "Spigot",
        "sponge" => "Sponge",
        "vanilla" => "Vanilla",
        "velocity" => "Velocity",
        "waterfall" => "Waterfall",
        _ => return LoaderTag::new(id.clone(), id),
    };
    LoaderTag::new(id, name)
}

/// 识别只需要项目归属、版本 id 与版本号，不解析依赖、发布时间和文件列表。
fn identified(wire: &WireVersion) -> IdentifiedVersion {
    IdentifiedVersion {
        project: ProjectRef::new(ProviderId::Modrinth, wire.project_id.clone()),
        id: wire.id.clone(),
        version: non_empty_version(wire.version_number.clone()),
    }
}

#[async_trait]
impl Provider for Modrinth {
    async fn search(&self, query: &SearchQuery) -> Result<SearchPage> {
        let mut facets = vec![vec![format!("project_type:{}", project_type(query.kind))]];
        if let Some(game_version) = &query.game_version {
            facets.push(vec![format!("versions:{game_version}")]);
        }
        if let Some(loader) = &query.loader {
            facets.push(vec![format!("categories:{loader}")]);
        }
        if let Some(category) = &query.category {
            facets.push(vec![format!("categories:{category}")]);
        }
        let facets = serde_json::to_string(&facets)?;

        let url = format!(
            "{BASE}/search?query={}&facets={}&index={}&offset={}&limit={}",
            encode_component(&query.text),
            encode_component(&facets),
            sort_index(&query.sort)?,
            query.offset,
            query.limit.clamp(1, MAX_LIMIT),
        );
        let fetched = self
            .source
            .fetch_shared(&url, &RequestOptions::default())
            .await?;
        let total = fetched
            .headers
            .get("x-total-hits")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse().ok());
        let page: WireSearch = fetched.json()?;
        Ok(SearchPage {
            items: page.hits.iter().filter_map(WireHit::to_summary).collect(),
            total,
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
        let url = format!("{BASE}/project/{}", encode_component(slug.trim()));
        let project: WireProject = self
            .source
            .fetch_json_with(&url, &RequestOptions::default())
            .await?;
        Ok(project.to_summary().filter(|summary| summary.kind == kind))
    }

    async fn projects(&self, ids: &[String]) -> Result<Vec<ProjectSummary>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut ids = ids.to_vec();
        ids.sort();
        ids.dedup();
        let url = format!(
            "{BASE}/projects?ids={}",
            encode_component(&json_array(&ids))
        );
        let projects: Vec<WireProject> = self
            .source
            .fetch_json_with(&url, &RequestOptions::default())
            .await?;
        Ok(projects
            .iter()
            .filter_map(WireProject::to_summary)
            .collect())
    }

    async fn game_versions(&self, project: &str) -> Result<Vec<String>> {
        let url = format!("{BASE}/project/{}", encode_component(project));
        let project: WireProject = self
            .source
            .fetch_json_with(&url, &RequestOptions::default())
            .await?;
        Ok(dedup(project.game_versions))
    }

    async fn version_summaries(
        &self,
        project: &str,
        filter: &VersionFilter,
    ) -> Result<Vec<VersionSummary>> {
        let versions = self.fetch_versions(project, filter).await?;
        let limit = filter.limit.max(1) as usize;
        let mut out = Vec::with_capacity(versions.len().min(limit));
        for version in versions.iter() {
            if filter
                .channel
                .is_some_and(|allowed| channel(&version.version_type) > allowed)
            {
                continue;
            }
            out.push(to_summary(version)?);
            if out.len() >= limit {
                break;
            }
        }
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
        let versions = self.fetch_versions(project, &filter).await?;
        let mut picker = LatestChannelPicker::default();
        for (index, version) in versions.iter().enumerate() {
            picker.push(to_summary(version)?, index);
        }
        let Some((summary, index)) = picker.finish() else {
            return Ok(None);
        };
        let detail_url = format!(
            "{BASE}/project/{}/version/{}",
            encode_component(project),
            encode_component(&summary.id)
        );
        self.source
            .remember_json(&detail_url, &RequestOptions::default(), &versions[index])?;
        Ok(Some(summary))
    }

    async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion> {
        let url = format!(
            "{BASE}/project/{}/version/{}",
            encode_component(project),
            encode_component(version_id)
        );
        let version: WireVersion = self
            .source
            .fetch_json_with(&url, &RequestOptions::default())
            .await
            .with_context(|| format!("{project} 没有版本 {version_id}"))?;
        self.convert_version(&version).await
    }

    async fn modpack_icon(&self, archive: &Path, _name: &str) -> Result<Option<Vec<u8>>> {
        let path = archive.to_path_buf();
        let sha1 = tokio::task::spawn_blocking(move || crate::local::cached_sha1(&path))
            .await
            .context("计算整合包摘要任务崩溃")?;
        if sha1.is_empty() {
            return Ok(None);
        }
        let url = format!("{BASE}/version_file/{sha1}?algorithm=sha1");
        let version: WireVersion = match self
            .source
            .fetch_json_with(&url, &RequestOptions::default())
            .await
        {
            Ok(version) => version,
            Err(err)
                if err
                    .downcast_ref::<HttpStatusError>()
                    .is_some_and(|error| error.status.as_u16() == 404) =>
            {
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        let project_url = format!("{BASE}/project/{}", encode_component(&version.project_id));
        let project: WireProject = self
            .source
            .fetch_json_with(&project_url, &RequestOptions::default())
            .await?;
        if project.project_type != "modpack" {
            return Ok(None);
        }
        let Some(icon_url) = project
            .icon_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
        else {
            return Ok(None);
        };
        if let Some(png_url) = icon_url
            .strip_suffix("_96.webp")
            .map(|base| format!("{base}.png"))
            && let Some(bytes) = fetch_bytes_if_present(&self.source, &png_url).await?
        {
            return Ok(Some(bytes));
        }
        fetch_bytes_if_present(&self.source, icon_url).await
    }

    fn version_page_url(
        &self,
        project: &ProjectSummary,
        version: &VersionSummary,
    ) -> Option<String> {
        let version_number = version
            .version
            .as_deref()
            .filter(|value| !value.trim().is_empty())?;
        if project.page_url.is_empty() {
            return None;
        }
        Some(format!(
            "{}/version/{}",
            project.page_url.trim_end_matches('/'),
            version_number
        ))
    }

    async fn options(&self, kind: ContentType) -> Result<ProviderOptions> {
        let (categories, loaders) =
            tokio::join!(self.fetch_categories(kind), self.fetch_loaders(kind));
        let categories = categories?;
        Ok(ProviderOptions {
            categories,
            loaders: loaders.unwrap_or_default(),
            sorts: SORTS
                .iter()
                .map(|(id, name)| SortTag::new(*id, *name))
                .collect(),
        })
    }
}

#[async_trait]
impl Identifier for Modrinth {
    async fn identify(&self, paths: &[PathBuf]) -> Result<HashMap<PathBuf, IdentifiedVersion>> {
        let hashed = crate::local::sha1_groups(paths).await;
        if hashed.is_empty() {
            return Ok(HashMap::new());
        }
        let mut hashes: Vec<String> = hashed.keys().cloned().collect();
        hashes.sort();
        let body = json!({ "hashes": hashes, "algorithm": "sha1" });
        let url = format!("{BASE}/version_files");
        let request = RequestOptions::post_json(&body)?;
        let found: BTreeMap<String, WireVersion> =
            self.source.fetch_json_with(&url, &request).await?;
        let mut out = HashMap::new();
        for (hash, version) in &found {
            if let Some(paths) = hashed.get(hash) {
                let version = identified(version);
                for path in paths {
                    out.insert(path.clone(), version.clone());
                }
            }
        }
        Ok(out)
    }
}

fn project_type(kind: ContentType) -> &'static str {
    match kind {
        ContentType::Mod => "mod",
        ContentType::ResourcePack => "resourcepack",
        ContentType::ShaderPack => "shader",
        ContentType::Modpack => "modpack",
    }
}

fn content_type(value: &str) -> Option<ContentType> {
    match value {
        "mod" => Some(ContentType::Mod),
        "resourcepack" => Some(ContentType::ResourcePack),
        "shader" => Some(ContentType::ShaderPack),
        "modpack" => Some(ContentType::Modpack),
        _ => None,
    }
}

fn page_url(kind: ContentType, slug: &str) -> String {
    format!("https://modrinth.com/{}/{slug}", project_type(kind))
}

fn non_empty_slug(slug: &str) -> Option<&str> {
    let slug = slug.trim();
    (!slug.is_empty()).then_some(slug)
}

fn sort_index(sort: &str) -> Result<&'static str> {
    match sort {
        "" | "relevance" => Ok("relevance"),
        "downloads" => Ok("downloads"),
        "updated" => Ok("updated"),
        "newest" => Ok("newest"),
        other => bail!("不支持的排序：{other}"),
    }
}

/// Modrinth 已知加载器 id；加载器集合有限，搜索命中里不在表里的标签都按类别处理。
fn is_known_loader(id: &str) -> bool {
    matches!(
        id.to_ascii_lowercase().as_str(),
        "fabric"
            | "quilt"
            | "forge"
            | "neoforge"
            | "liteloader"
            | "rift"
            | "babric"
            | "bta-babric"
            | "bukkit"
            | "bungeecord"
            | "canvas"
            | "datapack"
            | "folia"
            | "geyser"
            | "iris"
            | "java-agent"
            | "legacy-fabric"
            | "minecraft"
            | "modloader"
            | "nilloader"
            | "optifine"
            | "ornithe"
            | "paper"
            | "purpur"
            | "spigot"
            | "sponge"
            | "vanilla"
            | "velocity"
            | "waterfall"
    )
}

/// Modrinth 类别 id 的中文展示名；表里没有的类别保留原 id。
fn category_name(id: &str) -> Option<&'static str> {
    Some(match id {
        // 模组类别
        "adventure" => "冒险",
        "cursed" => "诅咒",
        "decoration" => "装饰",
        "economy" => "经济",
        "equipment" => "装备",
        "food" => "食物",
        "game-mechanics" => "游戏机制",
        "library" => "前置库",
        "magic" => "魔法",
        "management" => "管理",
        "minigame" => "小游戏",
        "mobs" => "生物",
        "optimization" => "优化",
        "social" => "社交",
        "storage" => "存储",
        "technology" => "科技",
        "transportation" => "交通",
        "utility" => "实用",
        "worldgen" => "世界生成",
        // 整合包类别（冒险 / 战斗 / 魔法 / 优化 / 科技等与模组共用）
        "challenging" => "挑战",
        "exploration" => "探索",
        "extra-large" => "超大型",
        "hardcore" => "硬核",
        "kitchen-sink" => "综合",
        "lightweight" => "轻量",
        "multiplayer" => "多人",
        "quests" => "任务",
        "skyblock" => "空岛",
        // 资源包类别（分辨率保留原样）
        "128x" => "128x",
        "16x" => "16x",
        "256x" => "256x",
        "32x" => "32x",
        "48x" => "48x",
        "512x+" => "512x+",
        "64x" => "64x",
        "8x-" => "8x-",
        "audio" => "音频",
        "blocks" => "方块",
        "combat" => "战斗",
        "core-shaders" => "核心光影",
        "entities" => "实体",
        "environment" => "环境",
        "fonts" => "字体",
        "gui" => "界面",
        "items" => "物品",
        "locale" => "语言",
        "modded" => "模组支持",
        "models" => "模型",
        "realistic" => "写实",
        "simplistic" => "简约",
        "themed" => "主题",
        "tweaks" => "调整",
        "vanilla-like" => "原版风格",
        // 光影类别
        "atmosphere" => "大气",
        "bloom" => "泛光",
        "cartoon" => "卡通",
        "colored-lighting" => "彩色光照",
        "fantasy" => "奇幻",
        "foliage" => "植被",
        "high" => "高配",
        "low" => "低配",
        "medium" => "中配",
        "path-tracing" => "路径追踪",
        "pbr" => "PBR",
        "potato" => "极低配",
        "reflections" => "反射",
        "screenshot" => "截图",
        "semi-realistic" => "半写实",
        "shadows" => "阴影",
        _ => return None,
    })
}

fn channel(value: &str) -> Channel {
    match value {
        "beta" => Channel::Beta,
        "alpha" => Channel::Alpha,
        _ => Channel::Release,
    }
}

fn relation_kind(value: &str) -> Option<RelationKind> {
    match value {
        "required" => Some(RelationKind::Required),
        "optional" => Some(RelationKind::Optional),
        "incompatible" => Some(RelationKind::Incompatible),
        "embedded" => Some(RelationKind::Bundled),
        _ => None,
    }
}

#[derive(Deserialize)]
struct WireSearch {
    #[serde(default)]
    hits: Vec<WireHit>,
}

#[derive(Deserialize)]
struct WireHit {
    project_id: String,
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    project_type: String,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: u64,
}

impl WireHit {
    fn to_summary(&self) -> Option<ProjectSummary> {
        let kind = content_type(&self.project_type)?;
        let slug = non_empty_slug(&self.slug)?;
        let page_url = page_url(kind, slug);
        let (categories, loaders) = split_tags(&self.categories);
        Some(ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, self.project_id.clone()),
            slug: slug.to_string(),
            page_url,
            name: self.title.clone(),
            description: self.description.clone(),
            categories,
            loaders,
            icon_url: self.icon_url.clone(),
            kind,
            downloads: self.downloads,
        })
    }
}

#[derive(Deserialize)]
struct WireProject {
    id: String,
    #[serde(default)]
    game_versions: Vec<String>,
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    project_type: String,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: u64,
}

impl WireProject {
    fn to_summary(&self) -> Option<ProjectSummary> {
        let kind = content_type(&self.project_type)?;
        let slug = non_empty_slug(&self.slug)?;
        let page_url = page_url(kind, slug);
        let categories = dedup(
            self.categories
                .iter()
                .map(|tag| {
                    let name = category_name(tag).unwrap_or(tag).to_string();
                    Category::new(tag.clone(), name)
                })
                .collect(),
        );
        let loaders = dedup(self.loaders.iter().map(|tag| loader_tag(tag)).collect());
        Some(ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, self.id.clone()),
            slug: slug.to_string(),
            page_url,
            name: self.title.clone(),
            description: self.description.clone(),
            categories,
            loaders,
            icon_url: self.icon_url.clone(),
            kind,
            downloads: self.downloads,
        })
    }
}

/// 搜索命中里的 `categories` 同时混有类别和平台加载器 id。
///
/// 已知加载器归入加载器；其余标签都按类别保留，展示名查表，未知的新类别原样保留。
fn split_tags(tags: &[String]) -> (Vec<Category>, Vec<LoaderTag>) {
    let mut categories = Vec::new();
    let mut loaders = Vec::new();
    for tag in tags {
        if is_known_loader(tag) {
            loaders.push(loader_tag(tag));
        } else {
            let name = category_name(tag).unwrap_or(tag).to_string();
            categories.push(Category::new(tag.clone(), name));
        }
    }
    (dedup(categories), dedup(loaders))
}

#[derive(Deserialize, Serialize, Clone)]
struct WireVersion {
    id: String,
    project_id: String,
    #[serde(default)]
    name: String,
    version_number: String,
    #[serde(default)]
    version_type: String,
    #[serde(default)]
    date_published: Option<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    dependencies: Vec<WireDependency>,
    #[serde(default)]
    files: Vec<WireFile>,
}

#[derive(Deserialize, Serialize, Clone)]
struct WireDependency {
    #[serde(default)]
    version_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    dependency_type: String,
}

#[derive(Deserialize, Serialize, Clone)]
struct WireFile {
    #[serde(default)]
    hashes: WireHashes,
    url: String,
    filename: String,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    size: u64,
}

#[derive(Deserialize, Serialize, Clone, Default)]
struct WireHashes {
    #[serde(default)]
    sha1: Option<String>,
    #[serde(default)]
    sha512: Option<String>,
}

impl From<WireFile> for PackageFile {
    fn from(file: WireFile) -> Self {
        Self {
            filename: file.filename,
            url: Some(file.url),
            primary: file.primary,
            size: file.size,
            sha1: file.hashes.sha1,
            sha512: file.hashes.sha512,
        }
    }
}

#[derive(Deserialize)]
struct WireCategory {
    name: String,
    project_type: String,
}

#[derive(Deserialize)]
struct WireLoader {
    name: String,
    #[serde(default)]
    supported_project_types: Vec<String>,
}

#[cfg(test)]
mod tests {
    use dmcl_mirror::{FetchOptions, MirrorPolicy, MirrorSet};

    use super::*;

    fn provider() -> Modrinth {
        Modrinth::new(Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialFirst,
        ))
    }

    fn wire_version(dependencies: Vec<WireDependency>) -> WireVersion {
        WireVersion {
            id: "version".to_string(),
            project_id: "project".to_string(),
            name: "Example 1.0.0".to_string(),
            version_number: "1.0.0".to_string(),
            version_type: "beta".to_string(),
            date_published: Some("2024-01-01T00:00:00Z".to_string()),
            game_versions: vec!["1.20.1".to_string()],
            loaders: vec!["fabric".to_string()],
            dependencies,
            files: vec![WireFile {
                hashes: WireHashes {
                    sha1: Some("aa".to_string()),
                    sha512: None,
                },
                url: "https://example.com/file.jar".to_string(),
                filename: "file.jar".to_string(),
                primary: true,
                size: 10,
            }],
        }
    }

    #[test]
    fn summaries_require_a_non_empty_slug() {
        let hit: WireHit = serde_json::from_str(
            r#"{"project_id":"p","slug":"   ","title":"T","project_type":"mod"}"#,
        )
        .unwrap();
        assert!(hit.to_summary().is_none());
        let hit: WireHit = serde_json::from_str(
            r#"{"project_id":"p","slug":" sodium ","title":"T","project_type":"mod"}"#,
        )
        .unwrap();
        assert_eq!(hit.to_summary().unwrap().slug, "sodium");
    }

    #[tokio::test]
    async fn project_level_dependencies_need_no_extra_request() {
        let version = provider()
            .convert_version(&wire_version(vec![WireDependency {
                version_id: Some("dep-version".to_string()),
                project_id: Some("dep".to_string()),
                dependency_type: "required".to_string(),
            }]))
            .await
            .unwrap();

        assert_eq!(version.display_name, "Example 1.0.0");
        assert_eq!(version.channel, Channel::Beta);
        assert_eq!(version.project.id, "project");
        assert_eq!(version.relations.len(), 1);
        assert_eq!(version.relations[0].project.id, "dep");
        assert_eq!(version.relations[0].version.as_deref(), Some("dep-version"));
        assert_eq!(version.relations[0].kind, RelationKind::Required);
        assert_eq!(version.primary_file().unwrap().sha1.as_deref(), Some("aa"));
    }

    #[tokio::test]
    async fn embedded_and_unknown_dependency_types_are_mapped() {
        let version = provider()
            .convert_version(&wire_version(vec![
                WireDependency {
                    version_id: None,
                    project_id: Some("bundled".to_string()),
                    dependency_type: "embedded".to_string(),
                },
                WireDependency {
                    version_id: None,
                    project_id: Some("unknown".to_string()),
                    dependency_type: "unsupported".to_string(),
                },
                WireDependency {
                    version_id: None,
                    project_id: Some("none".to_string()),
                    dependency_type: "optional".to_string(),
                },
            ]))
            .await
            .unwrap();

        assert_eq!(version.relations.len(), 2);
        assert_eq!(version.relations[0].kind, RelationKind::Bundled);
        assert_eq!(version.relations[1].kind, RelationKind::Optional);
    }

    #[test]
    fn identification_ignores_dependencies_and_publish_date() {
        let mut wire = wire_version(vec![WireDependency {
            version_id: Some("dep-version".to_string()),
            project_id: None,
            dependency_type: "required".to_string(),
        }]);
        wire.date_published = None;

        let identified = identified(&wire);

        assert_eq!(identified.project.id, "project");
        assert_eq!(identified.version.as_deref(), Some("1.0.0"));
    }

    #[test]
    fn summary_splits_loader_tags_from_categories() {
        let summary = WireHit {
            project_id: "project".to_string(),
            slug: "sodium".to_string(),
            title: "Sodium".to_string(),
            description: String::new(),
            project_type: "mod".to_string(),
            categories: vec![
                "fabric".to_string(),
                "optimization".to_string(),
                "kitchen-sink".to_string(),
                "quilt".to_string(),
                "optimization".to_string(),
            ],
            icon_url: None,
            downloads: 1,
        }
        .to_summary()
        .unwrap();

        assert_eq!(
            summary.categories,
            [
                Category::new("optimization", "优化"),
                Category::new("kitchen-sink", "综合")
            ]
        );
        assert_eq!(summary.loaders, [loader_tag("fabric"), loader_tag("quilt")]);
    }

    #[test]
    fn unknown_tags_are_categories_not_loaders() {
        let (categories, loaders) = split_tags(&[
            "16x".to_string(),
            "optimization".to_string(),
            "kitchen-sink".to_string(),
            "babric".to_string(),
            "custom-category".to_string(),
        ]);
        assert_eq!(
            categories,
            [
                Category::new("16x", "16x"),
                Category::new("optimization", "优化"),
                Category::new("kitchen-sink", "综合"),
                Category::new("custom-category", "custom-category")
            ]
        );
        assert_eq!(loaders, [loader_tag("babric")]);
    }

    #[test]
    fn project_summary_uses_declared_loaders() {
        let summary = WireProject {
            id: "project".to_string(),
            game_versions: vec!["1.20.1".to_string()],
            slug: "sodium".to_string(),
            title: "Sodium".to_string(),
            description: String::new(),
            project_type: "mod".to_string(),
            categories: vec!["optimization".to_string()],
            loaders: vec!["fabric".to_string(), "neoforge".to_string()],
            icon_url: None,
            downloads: 1,
        }
        .to_summary()
        .unwrap();

        assert_eq!(summary.categories, [Category::new("optimization", "优化")]);
        assert_eq!(
            summary.loaders,
            [loader_tag("fabric"), loader_tag("neoforge")]
        );
    }

    #[test]
    fn sort_options_map_to_modrinth_values() {
        for (id, _) in SORTS {
            assert!(sort_index(id).is_ok(), "{id}");
        }
        assert!(sort_index("name").is_err());
    }

    #[test]
    fn content_types_map_to_modrinth_values() {
        assert_eq!(content_type("mod"), Some(ContentType::Mod));
        assert_eq!(
            content_type("resourcepack"),
            Some(ContentType::ResourcePack)
        );
        assert_eq!(content_type("shader"), Some(ContentType::ShaderPack));
        assert_eq!(content_type("modpack"), Some(ContentType::Modpack));
        assert_eq!(
            page_url(ContentType::Mod, "sodium"),
            "https://modrinth.com/mod/sodium"
        );
        assert_eq!(
            page_url(ContentType::Modpack, "fabulously-optimized"),
            "https://modrinth.com/modpack/fabulously-optimized"
        );
    }
}
