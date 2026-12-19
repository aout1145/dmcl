//! 本地内容扫描。
//!
//! 扫描只产出展示信息；依赖关系来自在线版本。

pub mod mods;
mod packs;

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::Result;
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
    /// 文件名以 `.disabled` 结尾：已经停用的旧备份，仍然展示。
    pub fn disabled(&self) -> bool {
        is_disabled(&self.path)
    }
}

/// 路径是不是一个停用的 `.disabled` 备份。
pub fn is_disabled(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with(".disabled"))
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

/// 扫描 `game_dir` 下某类内容的顶层条目。
pub async fn scan(game_dir: &Path, kind: ContentType) -> Result<Vec<LocalContent>> {
    scan_dir(&game_dir.join(kind.dir()), kind).await
}

/// 直接扫描已解析好的内容目录（如 `.../mods`）。
pub async fn scan_dir(content_dir: &Path, kind: ContentType) -> Result<Vec<LocalContent>> {
    match kind {
        ContentType::Mod => mods::scan(content_dir).await,
        ContentType::ResourcePack | ContentType::ShaderPack => packs::scan(content_dir, kind).await,
    }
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
