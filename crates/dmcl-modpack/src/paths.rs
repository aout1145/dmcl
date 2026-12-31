//! 整合包相对路径的校验与规范化。

use std::path::{Component, Path, PathBuf};

use anyhow::{Result, bail};

/// 校验整合包里的相对路径并转成 `PathBuf`。
///
/// 统一按 Windows / Unix 都安全的规则检查：拒绝绝对路径、`..`、反斜杠、Windows 非法字符与
/// 保留设备名，并禁止写入 Dacite 自己的 `.dmcl/` 目录。
pub(crate) fn safe_relative(raw: &str) -> Result<PathBuf> {
    if raw.is_empty() {
        bail!("整合包条目路径为空");
    }
    if raw.contains('\\') {
        bail!("整合包条目路径不能包含反斜杠：{raw}");
    }
    if raw.split('/').any(str::is_empty) {
        bail!("整合包条目路径不合法：{raw}");
    }
    let mut names = Vec::new();
    for component in Path::new(raw).components() {
        let Component::Normal(name) = component else {
            bail!("整合包条目路径不合法：{raw}");
        };
        let Some(name) = name.to_str() else {
            bail!("整合包条目路径不是有效 UTF-8：{raw}");
        };
        check_component(name, raw)?;
        if names.is_empty() && name.eq_ignore_ascii_case(".dmcl") {
            bail!("整合包条目不能写入 .dmcl 目录：{raw}");
        }
        names.push(name.to_string());
    }
    Ok(names.into_iter().collect())
}

fn check_component(name: &str, raw: &str) -> Result<()> {
    if name.chars().any(char::is_control) {
        bail!("整合包条目路径包含控制字符：{raw}");
    }
    if let Some(ch) = name
        .chars()
        .find(|ch| matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|' | '/' | '\\'))
    {
        bail!("整合包条目路径包含非法字符「{ch}」：{raw}");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        bail!("整合包条目路径不能以点或空格结尾：{raw}");
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let reserved = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        );
    if reserved {
        bail!("整合包条目路径包含 Windows 保留名称「{name}」：{raw}");
    }
    Ok(())
}

/// 跨平台冲突检查键：统一小写并按 `/` 连接。
///
/// Windows / macOS 文件系统通常大小写不敏感，因此在所有平台都按小写查重。
pub(crate) fn path_key(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// 写入元数据时使用的稳定相对路径文本（始终用 `/` 分隔）。
pub(crate) fn forward_path(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_relative_accepts_normal_paths() {
        assert_eq!(
            safe_relative("mods/example.jar").unwrap(),
            PathBuf::from("mods").join("example.jar")
        );
        assert_eq!(
            safe_relative("config/sub/a b.toml").unwrap(),
            PathBuf::from("config").join("sub").join("a b.toml")
        );
    }

    #[test]
    fn safe_relative_rejects_unsafe_paths() {
        for bad in [
            "",
            "/absolute",
            "C:/drive",
            "../escape",
            "mods/../x",
            "a\\\\b",
            "a//b",
            ".dmcl/modpack.json",
            ".DMCL/x",
            "mods/CON.jar",
            "mods/a:b",
            "mods/trailing.",
            "mods/trailing ",
        ] {
            assert!(safe_relative(bad).is_err(), "应拒绝「{bad}」");
        }
    }

    #[test]
    fn path_keys_ignore_case_and_use_forward_slashes() {
        assert_eq!(
            path_key(Path::new("Mods/Foo.jar")),
            path_key(Path::new("mods/foo.jar"))
        );
    }
}
