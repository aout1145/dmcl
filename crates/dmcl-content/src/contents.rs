//! 已装内容：扫描某类内容目录，并查询各提供方识别版本。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::local::{self, LocalContent};
use crate::model::{ContentType, IdentifiedVersion};
use crate::provider::Providers;

/// 磁盘上的一个内容文件及其在线识别结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledContent {
    pub content: LocalContent,
    /// 在线识别到的版本，按 [`Providers`] 的注册顺序排列；同一个文件可能属于多个平台。
    pub identified: Vec<IdentifiedVersion>,
}

impl InstalledContent {
    /// 展示用：注册顺序里的第一个命中。
    pub fn primary(&self) -> Option<&IdentifiedVersion> {
        self.identified.first()
    }
}

/// 扫描并识别 `game_dir` 下某一类内容目录。
pub async fn scan(
    game_dir: &Path,
    kind: ContentType,
    providers: &Providers,
) -> Result<Vec<InstalledContent>> {
    let contents = local::scan(game_dir, kind).await?;
    Ok(classify(contents, providers).await)
}

/// 扫描并识别一个已经解析好的内容目录（如 `.../mods`）。
pub async fn scan_dir(
    content_dir: &Path,
    kind: ContentType,
    providers: &Providers,
) -> Result<Vec<InstalledContent>> {
    let contents = local::scan_dir(content_dir, kind).await?;
    Ok(classify(contents, providers).await)
}

/// 对已经扫描好的内容做多平台识别，避免重复扫描。
async fn classify(contents: Vec<LocalContent>, providers: &Providers) -> Vec<InstalledContent> {
    let files: Vec<(PathBuf, String)> = contents
        .iter()
        .filter(|content| !content.sha1.is_empty())
        .map(|content| (content.path.clone(), content.sha1.clone()))
        .collect();

    let mut identified: HashMap<PathBuf, Vec<IdentifiedVersion>> = HashMap::new();
    for file in providers.identify(&files).await {
        identified.entry(file.path).or_default().push(file.version);
    }

    contents
        .into_iter()
        .map(|content| {
            let versions = identified.remove(&content.path).unwrap_or_default();
            InstalledContent {
                content,
                identified: versions,
            }
        })
        .collect()
}
