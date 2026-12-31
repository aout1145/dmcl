//! 本地内容扫描。
//!
//! 扫描只产出展示信息；依赖关系来自在线版本。

mod mods;
mod packs;

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use dmcl_cache::FILE_HASH_CACHE;
use sha1::{Digest, Sha1};
use zip::ZipArchive;

use crate::model::{ContentType, Loader};

/// 一个内容文件及其解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalContent {
    pub path: PathBuf,
    pub kind: ContentType,
    /// 目录形态的内容包没有单文件哈希，留空。
    pub sha1: String,
    /// 模组可能有多条元数据；资源包和光影最多一条。
    pub entries: Vec<LocalEntry>,
}

impl LocalContent {
    /// 扫描已解析好的内容目录（如 `.../mods`）。
    pub async fn scan(content_dir: &Path, kind: ContentType) -> Result<Vec<LocalContent>> {
        match kind {
            ContentType::Mod => mods::scan(content_dir).await,
            ContentType::ResourcePack | ContentType::ShaderPack => {
                packs::scan(content_dir, kind).await
            }
            ContentType::Modpack => anyhow::bail!("整合包不是实例内容类型"),
        }
    }

    /// 文件名以 `.disabled` 结尾：已经停用的旧备份，仍然展示。
    pub fn disabled(&self) -> bool {
        is_disabled(&self.path)
    }
}

/// 路径是不是一个停用的 `.disabled` 备份。
fn is_disabled(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with(".disabled"))
}

pub(crate) fn disabled_path(path: &Path) -> bool {
    is_disabled(path)
}

/// 只列出内容目录里的顶层条目并计算单文件 SHA1，不解析元数据或图标。
pub(crate) async fn list_content_hashes(
    content_dir: &Path,
    kind: ContentType,
) -> Result<Vec<(PathBuf, String)>> {
    match kind {
        ContentType::Mod => {
            let files = mods::list_files(content_dir).await?;
            tokio::task::spawn_blocking(move || {
                parallel_map(files, |path| {
                    let sha1 = cached_sha1(&path);
                    (path, sha1)
                })
            })
            .await
            .context("计算内容文件摘要任务崩溃")
        }
        ContentType::ResourcePack | ContentType::ShaderPack => {
            let packs = packs::list_paths(content_dir, kind).await?;
            tokio::task::spawn_blocking(move || {
                parallel_map(packs, |(path, archive)| {
                    let sha1 = if archive {
                        cached_sha1(&path)
                    } else {
                        String::new()
                    };
                    (path, sha1)
                })
            })
            .await
            .context("计算内容文件摘要任务崩溃")
        }
        ContentType::Modpack => anyhow::bail!("整合包不是实例内容类型"),
    }
}

/// 取文件的 SHA1，内容未变化时复用进程内缓存；读不到文件时返回空串。
pub(crate) fn cached_sha1(path: &Path) -> String {
    FILE_HASH_CACHE
        .cached_digest(path, "sha1", sha1_file)
        .unwrap_or_default()
}

/// 流式计算文件 SHA1，避免把整个内容文件读进内存。
fn sha1_file(path: &Path) -> Result<String> {
    let mut file =
        std::fs::File::open(path).with_context(|| format!("无法打开 {}", path.display()))?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 在阻塞线程池里为一批路径计算 SHA1，并按哈希分组；空哈希（读不到文件）跳过。
pub(crate) async fn sha1_groups(paths: &[PathBuf]) -> HashMap<String, Vec<PathBuf>> {
    let paths = paths.to_vec();
    tokio::task::spawn_blocking(move || {
        let mut out: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let hashed = parallel_map(paths, |path| {
            let sha1 = cached_sha1(&path);
            (path, sha1)
        });
        for (path, sha1) in hashed {
            if !sha1.is_empty() {
                out.entry(sha1).or_default().push(path);
            }
        }
        out
    })
    .await
    .unwrap_or_else(|err| {
        eprintln!("计算文件 SHA1 的后台任务失败：{err}");
        HashMap::new()
    })
}

/// 从文件元数据里读到的展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEntry {
    /// 文件声明的本地 id（模组 modId）；资源包和光影没有。
    pub id: Option<String>,
    pub name: String,
    pub version: Option<String>,
    /// 本地元数据声明的加载器格式；资源包、光影和不依赖 Forge 的 OptiFine 没有。
    pub loader: Option<Loader>,
    pub description: Option<String>,
    pub icon: Option<Vec<u8>>,
}

/// 去掉 `§` 加一个字符的旧版格式码。
pub(crate) fn strip_formatting(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '§' {
            chars.next();
        } else {
            out.push(ch);
        }
    }
    out
}

/// 并行解析的文件数阈值：文件少时直接顺序处理，省掉线程开销。
const PARALLEL_THRESHOLD: usize = 8;

/// 在阻塞线程池内按文件分片并行解析，结果保持输入顺序。
pub(crate) fn parallel_map<T, R>(items: Vec<T>, parse: impl Fn(T) -> R + Sync) -> Vec<R>
where
    T: Send,
    R: Send,
{
    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(items.len());
    if workers <= 1 || items.len() < PARALLEL_THRESHOLD {
        return items.into_iter().map(parse).collect();
    }

    let chunk_size = items.len().div_ceil(workers);
    let mut items = items.into_iter();
    let parse = &parse;
    std::thread::scope(|scope| {
        let mut handles: Vec<std::thread::ScopedJoinHandle<'_, Vec<R>>> = Vec::new();
        loop {
            let chunk: Vec<T> = items.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            handles.push(scope.spawn(move || chunk.into_iter().map(parse).collect()));
        }
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("内容解析线程崩溃"))
            .collect()
    })
}

/// 读取一个 zip 条目；不存在、是目录或超过 `limit` 时返回 `None`。
pub(crate) fn read_entry(
    archive: &mut ZipArchive<File>,
    name: &str,
    limit: u64,
) -> Option<Vec<u8>> {
    let mut entry = archive.by_name(name).ok()?;
    if entry.size() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    entry
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_entry_names_match_scan_rules() {
        assert!(ContentType::Mod.matches_entry_name("example.jar"));
        assert!(ContentType::Mod.matches_entry_name("example.jar.disabled"));
        assert!(ContentType::Mod.matches_entry_name("EXAMPLE.JAR"));
        assert!(!ContentType::Mod.matches_entry_name("example.zip"));
        assert!(!ContentType::Mod.matches_entry_name("example.jar.part"));

        assert!(ContentType::ResourcePack.matches_entry_name("pack.zip"));
        assert!(ContentType::ResourcePack.matches_entry_name("My.Pack"));
        assert!(!ContentType::ResourcePack.matches_entry_name(".hidden"));
        assert!(!ContentType::ResourcePack.matches_entry_name("pack.zip.part"));
        assert!(!ContentType::ShaderPack.matches_entry_name("pack.zip.tmp"));
    }
}
