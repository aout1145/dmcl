//! 扫描 `<game_dir>/mods/` 下的模组文件。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::meta::ModMeta;
use super::parse;

/// 一个模组文件：实际路径和解析出的元数据。
///
/// multi-loader jar 会返回多条元数据；打不开或解析失败的 jar 返回空 `Vec`。
pub type ScannedMod = (PathBuf, Vec<ModMeta>);

/// 扫描 `<game_dir>/mods/`。
///
/// 只认顶层的 `*.jar` 和 `*.jar.disabled`；`mods/` 不存在时返回空列表。
/// 目录枚举用 tokio，zip 解析放进阻塞线程池。
pub async fn scan(game_dir: &Path) -> Result<Vec<ScannedMod>> {
    let mods_dir = game_dir.join("mods");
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

    tokio::task::spawn_blocking(move || {
        files
            .into_iter()
            .map(|path| {
                let metadata = parse::parse(&path);
                (path, metadata)
            })
            .collect::<Vec<ScannedMod>>()
    })
    .await
    .context("模组扫描任务崩溃")
}

fn is_mod_file_name(name: &str) -> bool {
    name.strip_suffix(".disabled")
        .unwrap_or(name)
        .ends_with(".jar")
}
