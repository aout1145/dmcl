//! 从 jar 里读取模组图标。

use std::collections::BTreeMap;
use std::fs::File;

use serde::Deserialize;
use zip::ZipArchive;

use super::read_entry;

/// 图标允许的最大解压大小。
const MAX_ICON_BYTES: u64 = 2 * 1024 * 1024;

/// Fabric / Quilt 的 `icon` 字段：路径或按尺寸排列的路径表。
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum IconSpec {
    Path(String),
    Sized(BTreeMap<String, String>),
}

impl IconSpec {
    /// 取出声明的路径；尺寸表取最大的一档。
    pub(crate) fn path(self) -> Option<String> {
        match self {
            Self::Path(path) => Some(path),
            Self::Sized(sizes) => sizes
                .into_iter()
                .max_by_key(|(size, _)| size.parse::<u32>().unwrap_or(0))
                .map(|(_, path)| path),
        }
    }
}

/// 按声明路径和固定回退顺序读取图标。
pub(crate) fn load(
    archive: &mut ZipArchive<File>,
    declared: Option<&str>,
    id: &str,
) -> Option<Vec<u8>> {
    let fallback = format!("assets/{id}/icon.png");
    let mut candidates = Vec::with_capacity(4);
    if let Some(path) = declared {
        candidates.push(path);
    }
    candidates.extend(["icon.png", "logo.png", fallback.as_str()]);

    candidates.into_iter().find_map(|path| {
        let name = normalize(path)?;
        let bytes = read_entry(archive, &name, MAX_ICON_BYTES)?;
        (!bytes.is_empty()).then_some(bytes)
    })
}

/// 把 jar 内路径归一化；绝对路径和 `..` 一律拒绝。
fn normalize(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    if path.starts_with('/') {
        return None;
    }

    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}
