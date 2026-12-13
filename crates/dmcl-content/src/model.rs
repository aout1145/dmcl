//! 跨软件源统一的内容模型。
//!
//! 平台 wire 类型只在 `provider` 的各个实现里出现，对外一律用这里的类型。

/// 内容来自哪个平台。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProviderId {
    CurseForge,
    Modrinth,
}

impl ProviderId {
    /// 展示用的名字。
    pub fn display_name(self) -> &'static str {
        match self {
            Self::CurseForge => "CurseForge",
            Self::Modrinth => "Modrinth",
        }
    }
}

/// 内容类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ContentType {
    Mod,
    ResourcePack,
    ShaderPack,
}

impl ContentType {
    /// 游戏目录下的子目录名。
    pub fn dir(self) -> &'static str {
        match self {
            Self::Mod => "mods",
            Self::ResourcePack => "resourcepacks",
            Self::ShaderPack => "shaderpacks",
        }
    }
}

/// 加载器。本地 jar 声明的格式与在线平台的加载器共用这一套名字。
///
/// 本地元数据只能声明前四种格式，且不是完整的兼容性集合：1.20.1 的 Forge 与 NeoForge
/// 共用 `META-INF/mods.toml` 和 `forge` 加载器 id，单看 jar 无法区分。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Loader {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
    LiteLoader,
    Rift,
}

impl Loader {
    /// 展示用的名字。
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
            Self::LiteLoader => "LiteLoader",
            Self::Rift => "Rift",
        }
    }
}

/// 一个平台上的项目，id 是该平台自己的项目 id，不做跨平台映射。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProjectRef {
    pub provider: ProviderId,
    pub id: String,
}

impl ProjectRef {
    pub fn new(provider: ProviderId, id: impl Into<String>) -> Self {
        Self {
            provider,
            id: id.into(),
        }
    }
}

/// 按本地文件哈希识别到的版本：只带项目归属和版本号。
///
/// 识别已装内容不需要依赖和文件列表，单独用一个轻量类型，避免为了展示去解析依赖。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifiedVersion {
    pub project: ProjectRef,
    /// 上游版本号。
    pub version: String,
}

/// 搜索、批量查询和界面展示用的项目摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub project: ProjectRef,
    /// 平台项目 slug。
    pub slug: String,
    /// 项目网页链接，由各提供方自己拼好。
    pub page_url: String,
    pub name: String,
    pub description: String,
    pub icon_url: Option<String>,
    pub kind: ContentType,
    pub downloads: u64,
}

/// 平台上的一个具体版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectVersion {
    pub project: ProjectRef,
    /// 平台版本 / 文件 id。
    pub id: String,
    /// 上游版本号。
    pub version: String,
    /// 发布渠道。
    pub channel: Channel,
    /// 平台发布时间；版本列表按它从新到旧排序。
    pub published: time::OffsetDateTime,
    pub game_versions: Vec<String>,
    /// 该版本支持的加载器；每个平台都映射到共用的 [`Loader`]。
    pub loaders: Vec<Loader>,
    pub relations: Vec<Relation>,
    pub files: Vec<PackageFile>,
}

impl ProjectVersion {
    /// 要安装的文件：优先 PRIMARY，没有标记时取第一个。
    pub fn primary_file(&self) -> Option<&PackageFile> {
        self.files
            .iter()
            .find(|file| file.primary)
            .or_else(|| self.files.first())
    }
}

/// 版本里的一个文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFile {
    pub filename: String,
    /// 作者禁止第三方分发时为空。
    pub url: Option<String>,
    /// 一个版本可以有多个文件，最多一个 PRIMARY。
    pub primary: bool,
    pub size: u64,
    pub sha1: Option<String>,
    pub sha512: Option<String>,
}

/// 一个版本与另一个项目的关系。CF 和 Modrinth 都把它叫 dependency，
/// 但里面包含「不兼容」「已内嵌」等不是安装目标的条目，所以叫 Relation。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    /// 目标项目，恒有值。
    pub project: ProjectRef,
    /// 平台钉住的具体版本；为空表示在项目内选最新兼容版本。
    pub version: Option<String>,
    pub kind: RelationKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationKind {
    /// 必须安装，安装时递归拉取。
    Required,
    /// 可选，不自动安装。
    Optional,
    /// 平台声明不能同时存在；当前不做冲突处理。
    Incompatible,
    /// 已经随文件提供（Modrinth `embedded`、CF `EmbeddedLibrary` / `Include`），不单独安装。
    Bundled,
}

/// 发布渠道，按稳定性从高到低排序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Channel {
    Release,
    Beta,
    Alpha,
}

/// 识别本地文件用的哈希算法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashKind {
    Sha1,
    Murmur2,
}
