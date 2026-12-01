//! jar 内各加载器元数据的解析调度。

mod fabric;
mod forge;
mod icon;
mod neoforge;
mod quilt;
mod xforge;

use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use zip::ZipArchive;

use super::meta::{Environment, ModMeta};

/// 单个元数据文件允许的最大解压大小。
const MAX_META_BYTES: u64 = 4 * 1024 * 1024;

/// 已解析、但图标还没从 jar 里读出来的模组。
pub(crate) struct ParsedMod {
    pub(crate) meta: ModMeta,
    /// 元数据里声明的图标路径；读不到时再走回退路径。
    pub(crate) icon_path: Option<String>,
}

/// 打开一个 jar，解析所有能识别的加载器元数据。
pub(crate) fn parse(path: &Path) -> Vec<ModMeta> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(mut archive) = ZipArchive::new(file) else {
        return Vec::new();
    };

    let mut parsed = Vec::new();
    if let Some(meta) = fabric::parse(&mut archive) {
        parsed.push(meta);
    }
    if let Some(meta) = quilt::parse(&mut archive) {
        parsed.push(meta);
    }
    parsed.extend(forge::parse(&mut archive));
    parsed.extend(neoforge::parse(&mut archive));

    for parsed_mod in &mut parsed {
        parsed_mod.meta.icon = icon::load(
            &mut archive,
            parsed_mod.icon_path.as_deref(),
            &parsed_mod.meta.id,
        );
    }
    parsed
        .into_iter()
        .map(|parsed_mod| parsed_mod.meta)
        .collect()
}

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

pub(crate) fn read_text(archive: &mut ZipArchive<File>, name: &str, limit: u64) -> Option<String> {
    let bytes = read_entry(archive, name, limit)?;
    let text = String::from_utf8(bytes).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// 去掉首尾空白，空串视为没有值。
pub(crate) fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 解析 Fabric / Quilt 的 `environment` 字段。
pub(crate) fn environment(value: Option<&str>) -> Environment {
    match value.unwrap_or("*") {
        value if value.eq_ignore_ascii_case("client") => Environment::Client,
        value if value.eq_ignore_ascii_case("server") => Environment::Server,
        _ => Environment::Both,
    }
}

/// 解析 Forge 依赖的 `side` 字段。
pub(crate) fn parse_side(value: &str) -> Option<Environment> {
    if value.eq_ignore_ascii_case("client") {
        Some(Environment::Client)
    } else if value.eq_ignore_ascii_case("server") {
        Some(Environment::Server)
    } else if value.eq_ignore_ascii_case("both") || value == "*" {
        Some(Environment::Both)
    } else {
        None
    }
}

/// Fabric / Quilt 元数据里的 `contact` 段。
#[derive(Deserialize, Default)]
pub(crate) struct Contact {
    #[serde(default)]
    pub(crate) homepage: Option<String>,
}

/// 兼容字符串和字符串数组的字段。
#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum StringList {
    One(String),
    Many(Vec<String>),
}

impl Default for StringList {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl StringList {
    pub(crate) fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(value) => vec![value],
            Self::Many(values) => values,
        }
    }
}
