//! 本地内容聚合：扫描、按清单分类，再用在线源识别版本。

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;

use crate::local::{self, LocalContent};
use crate::manifest::Manifest;
use crate::model::{ContentType, HashKind, ProjectVersion};
use crate::provider::Providers;

/// 磁盘上的一个内容文件及其归属。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledContent {
    pub content: LocalContent,
    /// 清单哈希命中：dmcl 作为依赖装的。
    pub managed: bool,
    /// 在线反查到的版本；识别不到为 None，此时不参与求解。
    pub identified: Option<ProjectVersion>,
}

/// 扫描所有内容目录，按清单分类，并尽量识别出在线版本。
pub async fn scan(
    game_dir: &Path,
    manifest: &Manifest,
    providers: &Providers,
) -> Result<Vec<InstalledContent>> {
    let mut contents = Vec::new();
    for kind in [
        ContentType::Mod,
        ContentType::ResourcePack,
        ContentType::ShaderPack,
    ] {
        contents.extend(local::scan(game_dir, kind).await?);
    }

    Ok(classify(contents, manifest, providers).await)
}

/// 对已经扫描好的内容做归属分类和在线识别，避免重复扫描。
pub async fn classify(
    contents: Vec<LocalContent>,
    manifest: &Manifest,
    providers: &Providers,
) -> Vec<InstalledContent> {
    let identified = identify(&contents, providers).await;
    contents
        .into_iter()
        .map(|content| {
            let managed = !content.sha1.is_empty() && manifest.is_managed(&content.sha1);
            let version = identified.get(&content.sha1).cloned();
            InstalledContent {
                content,
                managed,
                identified: version,
            }
        })
        .collect()
}

/// 按 `Providers` 的顺序识别，先认出来的源优先。
async fn identify(
    contents: &[LocalContent],
    providers: &Providers,
) -> HashMap<String, ProjectVersion> {
    let hashes: Vec<String> = contents
        .iter()
        .map(|content| content.sha1.clone())
        .filter(|hash| !hash.is_empty())
        .collect();
    if hashes.is_empty() {
        return HashMap::new();
    }

    let mut identified: HashMap<String, ProjectVersion> = HashMap::new();
    for provider in providers.iter() {
        // 指纹识别随 CurseForge 客户端一起接入；现在只有 SHA1 源。
        if provider.hash_kind() != HashKind::Sha1 {
            continue;
        }
        let pending: Vec<String> = hashes
            .iter()
            .filter(|hash| !identified.contains_key(*hash))
            .cloned()
            .collect();
        if pending.is_empty() {
            break;
        }
        let Ok(found) = provider.identify(&pending).await else {
            continue;
        };
        for file in found {
            identified.entry(file.hash).or_insert(file.version);
        }
    }
    identified
}
