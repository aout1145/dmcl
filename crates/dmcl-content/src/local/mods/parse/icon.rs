//! 从 jar 里读取模组图标。

use std::collections::BTreeMap;
use std::fs::File;

use serde::Deserialize;
use zip::ZipArchive;

use crate::local::read_entry;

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
    id: Option<&str>,
) -> Option<Vec<u8>> {
    let mut candidates = Vec::with_capacity(11);
    if let Some(path) = declared {
        candidates.extend(declared_paths(path));
    }
    candidates.extend(fallback_paths(id));

    candidates.iter().find_map(|path| {
        let name = normalize(path)?;
        let bytes = read_entry(archive, &name, MAX_ICON_BYTES)?;
        (!bytes.is_empty()).then_some(bytes)
    })
}

/// 元数据没有给出可用图标时，按常见位置依次查找；没有 modId 时跳过资源目录。
fn fallback_paths(id: Option<&str>) -> Vec<String> {
    let mut paths = vec!["icon.png".to_string(), "logo.png".to_string()];
    if let Some(id) = id {
        paths.extend([
            format!("assets/{id}/icon.png"),
            format!("assets/{id}/logo.png"),
            format!("assets/{id}/textures/icon.png"),
            format!("assets/{id}/textures/logo.png"),
        ]);
    }
    paths.extend([
        "pack.png".to_string(),
        "META-INF/icon.png".to_string(),
        "META-INF/logo.png".to_string(),
    ]);
    paths
}

/// 声明的路径可能是相对 jar 根的路径，也可能省略了 `assets/`（旧版 Forge 的资源路径），
/// 或带一个前导 `/`。都试一遍，先按原样。
fn declared_paths(path: &str) -> Vec<String> {
    let path = path.trim().trim_start_matches('/');
    if path.is_empty() {
        return Vec::new();
    }

    let mut paths = vec![path.to_string()];
    if !path.starts_with("assets/") {
        paths.push(format!("assets/{path}"));
    }
    paths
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
