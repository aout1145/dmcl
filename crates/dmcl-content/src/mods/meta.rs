//! 跨加载器归一后的模组元数据。

/// 元数据来自哪个加载器格式。
///
/// 这是「声明格式」，不是完整的兼容性集合：1.20.1 的 Forge 与 NeoForge 共用
/// `META-INF/mods.toml` 和 `forge` 加载器 id，单看 jar 无法区分二者。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModKind {
    Fabric,
    Quilt,
    Forge,
    NeoForge,
}

impl ModKind {
    /// 展示用名字。
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Fabric => "Fabric",
            Self::Quilt => "Quilt",
            Self::Forge => "Forge",
            Self::NeoForge => "NeoForge",
        }
    }
}

/// 模组或依赖声明自己适用的端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Environment {
    Both,
    Client,
    Server,
}

/// 模组声明依赖的另一个模组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModDependency {
    pub id: String,
    /// 原始版本范围字符串，不做求值。
    pub version_range: Option<String>,
    /// `false` 表示 Fabric 的 recommends / suggests、Forge 的可选依赖。
    pub required: bool,
    pub side: Option<Environment>,
}

/// 模组声明不兼容的另一个模组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModConflict {
    pub id: String,
    /// 原始版本范围字符串，不做求值。
    pub version_range: Option<String>,
    pub side: Option<Environment>,
}

/// 一个加载器格式解析出的模组元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModMeta {
    /// 声明格式；不是完整的兼容性集合（见 [`ModKind`]）。
    pub kind: ModKind,
    pub id: String,
    /// 显示名；元数据没有提供时回退到 `id`。
    pub name: String,
    pub version: Option<String>,
    /// 图标原始字节，通常是 PNG。
    pub icon: Option<Vec<u8>>,
    pub description: Option<String>,
    pub authors: Vec<String>,
    pub license: Option<String>,
    pub homepage: Option<String>,
    pub environment: Environment,
    /// 加载器版本范围，原始字符串。
    pub loader_range: Option<String>,
    /// Minecraft 版本范围，原始字符串。
    pub minecraft_range: Option<String>,
    pub dependencies: Vec<ModDependency>,
    pub conflicts: Vec<ModConflict>,
}
