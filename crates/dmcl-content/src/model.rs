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
///
/// 模组、资源包与光影是实例内容目录里的内容；整合包只用于在线浏览与选择，不是实例内容
/// 目录类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ContentType {
    Mod,
    ResourcePack,
    ShaderPack,
    Modpack,
}

impl ContentType {
    /// 游戏目录下的子目录名。
    ///
    /// 整合包不是实例内容类型，没有内容目录；对 `Modpack` 调用会 panic。
    pub fn dir(self) -> &'static str {
        match self {
            Self::Mod => "mods",
            Self::ResourcePack => "resourcepacks",
            Self::ShaderPack => "shaderpacks",
            Self::Modpack => panic!("整合包不是实例内容类型，没有内容目录"),
        }
    }

    /// 是否按加载器筛选并参与兼容性判断：模组与整合包使用加载器，资源包与光影不使用。
    pub fn uses_loader(self) -> bool {
        matches!(self, Self::Mod | Self::Modpack)
    }

    /// 内容目录里某个顶层条目名是否可能是该类内容；本地扫描与目录监听共用。
    ///
    /// 模组只认 `.jar`（可带 `.disabled` 后缀），资源包与光影既可能是 zip 文件也可能是
    /// 未打包目录，无法只按名字区分，因此只排除隐藏条目和下载临时文件。整合包不在实例
    /// 内容目录里，对 `Modpack` 调用会 panic。
    pub fn matches_entry_name(self, name: &str) -> bool {
        match self {
            Self::Mod => {
                let name = name.strip_suffix(".disabled").unwrap_or(name);
                std::path::Path::new(name)
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("jar"))
            }
            Self::ResourcePack | Self::ShaderPack => {
                !name.starts_with('.') && !name.ends_with(".part") && !name.ends_with(".tmp")
            }
            Self::Modpack => panic!("整合包不是实例内容类型，没有内容目录条目"),
        }
    }
}

/// 本地 jar 声明的加载器格式；到在线平台加载器 id / 展示名的转换由提供方层完成。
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

/// 平台加载器标签：原始 id + 展示名。未知的新加载器 id 会原样保留，展示名回退为 id。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LoaderTag {
    pub id: String,
    pub name: String,
}

impl LoaderTag {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }
}

/// 平台类别或筛选标签：原始 id + 展示名。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Category {
    pub id: String,
    pub name: String,
}

impl Category {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }
}

/// 平台排序项：原始 id + 展示名。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SortTag {
    pub id: String,
    pub name: String,
}

impl SortTag {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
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

/// 按本地文件哈希识别到的版本：只带项目归属、平台版本 id 与可选的版本号。
///
/// 识别已装内容不需要依赖和文件列表，单独用一个轻量类型，避免为了展示去解析依赖。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifiedVersion {
    pub project: ProjectRef,
    /// 平台版本 / 文件 id。
    pub id: String,
    /// 平台提供的版本号；平台没有独立版本号（如 CurseForge）时为空。
    pub version: Option<String>,
}

impl IdentifiedVersion {
    /// 判断已识别版本与平台返回的最新版本是否为同一版本。
    ///
    /// 优先比较平台版本 id；版本号都存在时也按版本号比较，兼容平台没有独立版本号的情况。
    pub fn matches(&self, latest: &VersionSummary) -> bool {
        if !self.id.is_empty() && latest.id == self.id {
            return true;
        }
        match (&self.version, &latest.version) {
            (Some(installed), Some(latest)) => {
                let installed = installed.trim();
                let latest = latest.trim();
                !installed.is_empty() && installed == latest
            }
            _ => false,
        }
    }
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
    /// 平台类别：原始类别 id 与展示名（不含加载器标签）。
    pub categories: Vec<Category>,
    /// 项目支持的加载器：原始加载器 id 与展示名；未知加载器 id 原样保留。
    pub loaders: Vec<LoaderTag>,
    pub icon_url: Option<String>,
    pub kind: ContentType,
    pub downloads: u64,
}

/// 版本列表中的摘要：展示、排序和下载文件所需的信息，不含依赖关系。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionSummary {
    pub project: ProjectRef,
    /// 平台版本 / 文件 id。
    pub id: String,
    /// 平台提供的版本号；平台没有独立版本号时为空，不回退到文件名。
    pub version: Option<String>,
    /// 平台提供的可读标题（如 Modrinth 的版本 name、CurseForge 的文件 displayName）；
    /// 缺失时回退版本号或文件名。
    pub display_name: String,
    /// 发布渠道。
    pub channel: Channel,
    /// 平台发布时间；版本列表按它从新到旧排序。
    pub published: time::OffsetDateTime,
    pub game_versions: Vec<String>,
    /// 该版本支持的加载器：原始加载器 id 与展示名；未知加载器 id 原样保留。
    pub loaders: Vec<LoaderTag>,
    pub files: Vec<PackageFile>,
}

impl VersionSummary {
    /// 要安装的文件：优先 PRIMARY，没有标记时取第一个。
    pub fn primary_file(&self) -> Option<&PackageFile> {
        self.files
            .iter()
            .find(|file| file.primary)
            .or_else(|| self.files.first())
    }

    /// 补上依赖关系，组成完整版本。
    pub fn with_relations(self, relations: Vec<Relation>) -> ProjectVersion {
        ProjectVersion {
            summary: self,
            relations,
        }
    }

    /// 版本是否兼容当前检索的游戏版本与加载器；空列表表示不限制。
    pub fn is_compatible(&self, game_version: Option<&str>, loader: Option<&str>) -> bool {
        if let Some(wanted) = game_version
            && !self.game_versions.is_empty()
            && !self.game_versions.iter().any(|value| value == wanted)
        {
            return false;
        }
        if let Some(wanted) = loader
            && !self.loaders.is_empty()
            && !self
                .loaders
                .iter()
                .any(|loader| loader.id.eq_ignore_ascii_case(wanted))
        {
            return false;
        }
        true
    }

    /// 两个版本是否表示同一个发布版本（跨平台比较时不依赖发布时间与标题文案）。
    ///
    /// 比较项目内版本 id、主文件哈希；同一提供方内再比较平台给出的版本号字段。
    /// 不解析展示文案中的版本号。
    pub fn same_version(&self, other: &Self) -> bool {
        if self.project == other.project && self.id == other.id {
            return true;
        }
        if let (Some(left), Some(right)) = (self.primary_file(), other.primary_file()) {
            for (left, right) in [
                (left.sha512.as_deref(), right.sha512.as_deref()),
                (left.sha1.as_deref(), right.sha1.as_deref()),
            ] {
                if let (Some(left), Some(right)) = (left, right)
                    && !left.trim().is_empty()
                    && left.trim().eq_ignore_ascii_case(right.trim())
                {
                    return true;
                }
            }
        }
        if let (Some(left), Some(right)) = (self.version.as_deref(), other.version.as_deref())
            && !left.trim().is_empty()
            && left.trim().eq_ignore_ascii_case(right.trim())
        {
            return true;
        }
        false
    }

    /// 版本展示标签：优先版本号，其次标题，最后回退文件名。
    pub fn label(&self, file_name: &str) -> String {
        if let Some(value) = self
            .version
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            value.to_string()
        } else if !self.display_name.trim().is_empty() {
            self.display_name.clone()
        } else {
            file_name.to_string()
        }
    }
}

/// 完整版本：版本摘要与依赖关系。依赖解析和递归安装只能使用这个类型；
/// `Provider::version` 返回它，`Provider::versions` 返回不含依赖的 [`VersionSummary`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectVersion {
    pub summary: VersionSummary,
    pub relations: Vec<Relation>,
}

impl std::ops::Deref for ProjectVersion {
    type Target = VersionSummary;

    fn deref(&self) -> &Self::Target {
        &self.summary
    }
}

/// 版本里的一个文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFile {
    pub filename: String,
    /// 平台没有可用下载地址时为 `None`；CurseForge 会回退到 CDN 地址。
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
