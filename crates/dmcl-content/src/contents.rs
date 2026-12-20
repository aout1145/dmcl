//! 已装内容：磁盘文件及其在线识别结果。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::local::{self, LocalContent};
use crate::model::{ContentType, IdentifiedVersion, ProviderId};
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

/// 只列出内容文件并按指定内容源识别版本，不解析本地元数据与图标。
pub(crate) async fn identify_dir(
    content_dir: &Path,
    kind: ContentType,
    providers: &Providers,
    needed: &[ProviderId],
) -> Result<HashMap<PathBuf, Vec<IdentifiedVersion>>> {
    let paths = local::list_content_paths(content_dir, kind).await?;
    Ok(providers.identify(needed, &paths).await)
}
