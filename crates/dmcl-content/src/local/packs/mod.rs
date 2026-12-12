//! 扫描 `<game_dir>/resourcepacks/` 与 `<game_dir>/shaderpacks/`。
//!
//! 两种内容都可以是 zip 或未打包目录：名称取文件 / 目录名，图标取根目录的 `pack.png`。
//! 资源包额外读 `pack.mcmeta` 的描述；光影没有统一的元数据格式，只显示名称和图标。
//! 目录形态没有单文件哈希，`sha1` 留空。

mod meta;
#[cfg(test)]
mod tests;

use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha1::{Digest, Sha1};
use zip::ZipArchive;

use crate::local::{parallel_map, read_entry, LocalContent, LocalEntry};
use crate::model::ContentType;

/// 元数据文件允许的最大解压大小。
const MAX_META_BYTES: u64 = 4 * 1024 * 1024;
/// 图标允许的最大解压大小。
const MAX_ICON_BYTES: u64 = 2 * 1024 * 1024;

/// 一个待解析的内容包。
struct Pack {
    path: PathBuf,
    /// zip 包要算单文件哈希，目录没有。
    archive: bool,
}

/// 扫描 `game_dir` 下 `kind` 对应的目录。
pub async fn scan(game_dir: &Path, kind: ContentType) -> Result<Vec<LocalContent>> {
    let dir = game_dir.join(kind.dir());
    let mut entries = match tokio::fs::read_dir(&dir).await {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("无法读取 {}", dir.display())),
    };

    let mut packs = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .with_context(|| format!("无法读取 {}", dir.display()))?
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        // 隐藏文件 / 目录不是内容包。
        if name.starts_with('.') {
            continue;
        }
        // 跟随软链接；断链或其它错误直接跳过。
        let Ok(metadata) = tokio::fs::metadata(entry.path()).await else {
            continue;
        };
        if metadata.is_dir() {
            packs.push(Pack {
                path: entry.path(),
                archive: false,
            });
        } else if metadata.is_file() && is_zip_name(&name) {
            packs.push(Pack {
                path: entry.path(),
                archive: true,
            });
        }
    }

    packs.sort_by(|left, right| {
        let left = left.path.file_name().unwrap_or_default().to_string_lossy();
        let right = right.path.file_name().unwrap_or_default().to_string_lossy();
        left.to_lowercase()
            .cmp(&right.to_lowercase())
            .then_with(|| left.cmp(&right))
    });

    tokio::task::spawn_blocking(move || parallel_map(packs, |pack| parse(pack, kind)))
        .await
        .context("内容包扫描任务崩溃")
}

fn parse(pack: Pack, kind: ContentType) -> LocalContent {
    let mut entry = LocalEntry {
        id: None,
        name: pack_name(&pack.path, pack.archive),
        version: None,
        loader: None,
        description: None,
        icon: None,
    };

    let sha1 = if pack.archive {
        std::fs::read(&pack.path)
            .map(|bytes| hex::encode(Sha1::digest(bytes)))
            .unwrap_or_default()
    } else {
        String::new()
    };

    if pack.archive {
        if let Ok(file) = File::open(&pack.path) {
            if let Ok(mut archive) = ZipArchive::new(file) {
                if kind == ContentType::ResourcePack {
                    entry.description = read_entry(&mut archive, "pack.mcmeta", MAX_META_BYTES)
                        .as_deref()
                        .and_then(meta::description);
                }
                entry.icon = read_entry(&mut archive, "pack.png", MAX_ICON_BYTES);
            }
        }
    } else {
        if kind == ContentType::ResourcePack {
            entry.description = read_file(&pack.path.join("pack.mcmeta"), MAX_META_BYTES)
                .as_deref()
                .and_then(meta::description);
        }
        entry.icon = read_file(&pack.path.join("pack.png"), MAX_ICON_BYTES);
    }

    LocalContent {
        path: pack.path,
        kind,
        sha1,
        entries: vec![entry],
    }
}

/// 名称去掉 `.disabled`；zip 再去掉扩展名，目录名里的点要保留。
fn pack_name(path: &Path, archive: bool) -> String {
    let file_name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = file_name.strip_suffix(".disabled").unwrap_or(&file_name);
    if archive {
        strip_zip_suffix(name).to_string()
    } else {
        name.to_string()
    }
}

fn is_zip_name(name: &str) -> bool {
    has_zip_suffix(name.strip_suffix(".disabled").unwrap_or(name))
}

fn has_zip_suffix(name: &str) -> bool {
    name.len() >= 4 && name.as_bytes()[name.len() - 4..].eq_ignore_ascii_case(b".zip")
}

fn strip_zip_suffix(name: &str) -> &str {
    if has_zip_suffix(name) {
        &name[..name.len() - 4]
    } else {
        name
    }
}

/// 读取目录包里的单个文件；不存在、不是文件或超过 `limit` 时返回 `None`。
fn read_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    std::fs::read(path).ok()
}
