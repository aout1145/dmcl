//! 扫描 `<game_dir>/mods/` 下的模组文件。

mod meta;
mod parse;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha1::{Digest, Sha1};

use crate::local::{parallel_map, LocalContent, LocalEntry};
use crate::model::ContentType;
use meta::ParsedMeta;

/// 扫描 `<game_dir>/mods/`。
///
/// 只认顶层的 `*.jar` 和 `*.jar.disabled`；`mods/` 不存在时返回空列表。
/// 目录枚举用 tokio，哈希和 zip 解析放进阻塞线程池，并在线程池内按文件分片并行。
pub async fn scan(game_dir: &Path) -> Result<Vec<LocalContent>> {
    let mods_dir = game_dir.join(ContentType::Mod.dir());
    let mut entries = match tokio::fs::read_dir(&mods_dir).await {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("无法读取 {}", mods_dir.display())),
    };

    let mut files = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .with_context(|| format!("无法读取 {}", mods_dir.display()))?
    {
        // 跟随文件软链接：共享模组时常见。断链或其它错误直接跳过。
        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        if !metadata.is_file() || !is_mod_file_name(&entry.file_name().to_string_lossy()) {
            continue;
        }
        files.push(entry.path());
    }

    files.sort_by(|left, right| {
        let left = left.file_name().unwrap_or_default().to_string_lossy();
        let right = right.file_name().unwrap_or_default().to_string_lossy();
        left.to_lowercase()
            .cmp(&right.to_lowercase())
            .then_with(|| left.cmp(&right))
    });

    tokio::task::spawn_blocking(move || parallel_map(files, parse_file))
        .await
        .context("模组扫描任务崩溃")
}

fn parse_file(path: PathBuf) -> LocalContent {
    let sha1 = std::fs::read(&path)
        .map(|bytes| hex::encode(Sha1::digest(bytes)))
        .unwrap_or_default();
    let entries = parse::parse(&path).into_iter().map(entry).collect();
    LocalContent {
        path,
        kind: ContentType::Mod,
        sha1,
        entries,
    }
}

fn entry(meta: ParsedMeta) -> LocalEntry {
    LocalEntry {
        id: meta.id,
        name: meta.name,
        version: meta.version,
        loader: meta.loader,
        description: meta.description,
        icon: meta.icon,
    }
}

fn is_mod_file_name(name: &str) -> bool {
    name.strip_suffix(".disabled")
        .unwrap_or(name)
        .ends_with(".jar")
}
