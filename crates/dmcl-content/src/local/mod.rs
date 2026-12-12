//! 本地内容扫描。
//!
//! 扫描只产出展示信息；依赖、冲突和可选建议一律来自在线版本。

pub mod mods;

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::model::{ContentType, ModLoader};

/// 一个内容文件及其解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalContent {
    pub path: PathBuf,
    pub kind: ContentType,
    pub sha1: String,
    /// 模组可能有多条元数据；资源包最多一条。
    pub entries: Vec<LocalEntry>,
}

/// 从文件元数据里读到的展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEntry {
    /// 文件声明的本地 id（模组 modId）；资源包没有。
    pub id: Option<String>,
    pub name: String,
    pub version: Option<String>,
    /// 本地元数据声明的加载器格式；资源包和不依赖 Forge 的 OptiFine 没有。
    pub loader: Option<ModLoader>,
    pub description: Option<String>,
    pub icon: Option<Vec<u8>>,
}

/// 扫描 `game_dir` 下某类内容的顶层文件。
///
/// 资源包和光影还没有解析器，先返回空列表。
pub async fn scan(game_dir: &Path, kind: ContentType) -> Result<Vec<LocalContent>> {
    match kind {
        ContentType::Mod => mods::scan(game_dir).await,
        ContentType::ResourcePack | ContentType::ShaderPack => Ok(Vec::new()),
    }
}
