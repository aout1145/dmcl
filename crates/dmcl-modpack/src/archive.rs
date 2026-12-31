//! 本地整合包 zip 的读取与覆盖层提取。

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use zip::ZipArchive;

use crate::hash::{sha1_bytes, sha1_file};
use crate::metadata::MetadataFile;
use crate::model::ModpackFormat;
use crate::paths::{forward_path, path_key, safe_relative};

/// 读取归档里的整合包清单及其格式；`modrinth.index.json` 优先于 `manifest.json`。
pub(crate) fn read_manifest(path: &Path) -> Result<Option<(ModpackFormat, String)>> {
    let file = File::open(path).with_context(|| format!("无法打开整合包 {}", path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("无法解析整合包 {}：不是有效的 zip 文件", path.display()))?;
    for (name, format) in [
        ("modrinth.index.json", ModpackFormat::Modrinth),
        ("manifest.json", ModpackFormat::CurseForge),
    ] {
        if let Some(text) = read_entry(&mut archive, name)? {
            return Ok(Some((format, text)));
        }
    }
    Ok(None)
}

fn read_entry(archive: &mut ZipArchive<File>, name: &str) -> Result<Option<String>> {
    let mut entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("无法读取整合包条目 {name}")),
    };
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .with_context(|| format!("整合包条目 {name} 不是有效 UTF-8 文本"))?;
    Ok(Some(text))
}

/// 把归档里指定目录下的条目提取到 `dest`，返回写入的覆盖层文件清单与 SHA1。
///
/// 目录名是归档里的前缀（如 `overrides` / `client-overrides`），条目路径再次按跨平台
/// 安全的相对路径校验。`previous` 为 `None` 时直接覆盖（安装）；为 `Some` 时只在目标
/// 不存在、或目标内容与上次记录的摘要一致时写入，用户添加或修改过的文件保持不变。
type BeforeWrite<'a> = &'a dyn Fn(&Path) -> Result<()>;

pub(crate) fn extract_overrides(
    archive_path: &Path,
    roots: &[String],
    dest: &Path,
    previous: Option<&[MetadataFile]>,
    before_write: Option<BeforeWrite<'_>>,
) -> Result<Vec<MetadataFile>> {
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    let previous: Option<HashMap<String, &str>> = previous.map(|files| {
        files
            .iter()
            .filter_map(|file| {
                file.sha1
                    .as_deref()
                    .map(|sha1| (path_key(Path::new(&file.path)), sha1))
            })
            .collect()
    });
    let file = File::open(archive_path)
        .with_context(|| format!("无法打开整合包 {}", archive_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("无法解析整合包 {}", archive_path.display()))?;
    let prefixes: Vec<String> = roots
        .iter()
        .map(|root| format!("{}/", root.trim_end_matches('/')))
        .collect();
    let mut overwrite_ok: HashMap<String, bool> = HashMap::new();
    let mut records: BTreeMap<String, MetadataFile> = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .with_context(|| format!("无法读取整合包条目 #{index}"))?;
        if entry.is_dir() {
            continue;
        }
        let raw = entry
            .name()
            .with_context(|| format!("无法读取整合包条目 #{index} 的名称"))?
            .into_owned();
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            bail!("整合包覆盖层不能包含符号链接：{raw}");
        }
        let Some(relative) = extract_under_prefixes(&raw, &prefixes) else {
            continue;
        };
        let relative = safe_relative(relative)?;
        let key = path_key(&relative);
        let target: PathBuf = dest.join(&relative);
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut bytes)
            .with_context(|| format!("无法读取整合包条目 {raw}"))?;
        let can_write = match overwrite_ok.get(&key) {
            Some(can_write) => *can_write,
            None => {
                let can_write = can_overwrite(&target, &key, previous.as_ref())?;
                overwrite_ok.insert(key.clone(), can_write);
                can_write
            }
        };
        if can_write {
            if let Some(before_write) = before_write {
                before_write(&target)?;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("无法创建 {}", parent.display()))?;
            }
            std::fs::write(&target, &bytes)
                .with_context(|| format!("无法写入 {}", target.display()))?;
        }
        records.insert(
            key,
            MetadataFile {
                path: forward_path(&relative),
                size: Some(bytes.len() as u64),
                sha1: Some(sha1_bytes(&bytes)),
                sha512: None,
                project_id: None,
                file_id: None,
            },
        );
    }
    Ok(records.into_values().collect())
}

fn can_overwrite(
    target: &Path,
    key: &str,
    previous: Option<&HashMap<String, &str>>,
) -> Result<bool> {
    match std::fs::symlink_metadata(target) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(err) => Err(err).with_context(|| format!("无法读取 {}", target.display())),
        Ok(metadata) => {
            if metadata.is_dir() {
                return Ok(false);
            }
            let Some(previous) = previous else {
                return Ok(true);
            };
            let Some(old_sha1) = previous.get(key) else {
                return Ok(false);
            };
            let current = sha1_file(target)?;
            Ok(current.eq_ignore_ascii_case(old_sha1))
        }
    }
}

fn extract_under_prefixes<'a>(name: &'a str, prefixes: &[String]) -> Option<&'a str> {
    prefixes.iter().find_map(|prefix| name.strip_prefix(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn zip_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            for (name, bytes) in entries {
                writer.start_file(*name, options).unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
        }
        buffer
    }

    #[test]
    fn overrides_apply_in_order_and_ignore_other_directories() {
        let dir =
            std::env::temp_dir().join(format!("dmcl-modpack-overrides-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("pack.mrpack");
        let bytes = zip_with(&[
            ("overrides/config/a.toml", b"base"),
            ("client-overrides/config/a.toml", b"client"),
            ("overrides/mods/x.jar", b"x"),
            ("modrinth.index.json", b"{}"),
            ("server-overrides/server.properties", b"s"),
        ]);
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.join("dest");
        std::fs::create_dir_all(&dest).unwrap();

        let files = extract_overrides(
            &archive,
            &["overrides".to_string(), "client-overrides".to_string()],
            &dest,
            None,
            None,
        )
        .unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|file| file.sha1.is_some()));

        assert_eq!(
            std::fs::read_to_string(dest.join("config/a.toml")).unwrap(),
            "client"
        );
        assert_eq!(std::fs::read(dest.join("mods/x.jar")).unwrap(), b"x");
        assert!(!dest.join("server.properties").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overrides_reject_path_traversal() {
        let dir =
            std::env::temp_dir().join(format!("dmcl-modpack-zip-slip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("pack.zip");
        let bytes = zip_with(&[("overrides/../escaped.txt", b"x")]);
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.join("dest");
        std::fs::create_dir_all(&dest).unwrap();

        assert!(
            extract_overrides(&archive, &["overrides".to_string()], &dest, None, None).is_err()
        );
        assert!(!dir.join("escaped.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
