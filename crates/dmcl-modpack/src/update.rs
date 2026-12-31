//! 升级已有整合包实例：校验 Minecraft 版本与加载器类型一致，更新加载器版本（如需要）、
//! 下载新清单文件、删除旧清单多余文件并写入新覆盖层与元数据。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use dmcl_download::file_ok;
use dmcl_game::VersionRef;
use dmcl_install::{
    InstallOptions, InstallOutcome, LoaderRequest, LoaderUpdate, update_loaders_task_with,
};
use dmcl_mcmeta::layout::version_dir;
use dmcl_task::{TaskContext, TaskGraph, task_fn};

use crate::archive;
use crate::hash::{sha1_file, sha512_file};
use crate::install::{download_items, wait_downloads};
use crate::metadata::{
    MetadataLoader, ModpackMetadata, metadata_of, metadata_path, write_metadata,
};
use crate::model::{Modpack, ModpackLoader};
use crate::paths::{path_key, safe_relative};

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

struct BackupEntry {
    target: PathBuf,
    backup: Option<PathBuf>,
}

/// 升级前备份会被改动的文件；任务成功或回滚结束后随引用计数归零删除备份目录。
struct BackupDir {
    path: PathBuf,
    seq: AtomicU64,
}

impl Drop for BackupDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

impl BackupDir {
    fn create() -> Result<Arc<Self>> {
        let sequence = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "dacite-modpack-update-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path)
            .with_context(|| format!("无法创建整合包更新备份目录 {}", path.display()))?;
        Ok(Arc::new(Self {
            path,
            seq: AtomicU64::new(0),
        }))
    }

    fn backup(&self, target: &Path) -> Result<BackupEntry> {
        match std::fs::metadata(target) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(BackupEntry {
                target: target.to_path_buf(),
                backup: None,
            }),
            Err(err) => Err(err).with_context(|| format!("无法读取 {}", target.display())),
            Ok(metadata) => {
                if !metadata.is_file() {
                    bail!("无法备份非普通文件 {}", target.display());
                }
                let sequence = self.seq.fetch_add(1, Ordering::Relaxed);
                let backup = self.path.join(format!("{sequence}.bak"));
                std::fs::copy(target, &backup)
                    .with_context(|| format!("无法备份 {}", target.display()))?;
                Ok(BackupEntry {
                    target: target.to_path_buf(),
                    backup: Some(backup),
                })
            }
        }
    }
}

fn register_rollback(
    ctx: &TaskContext,
    backup_dir: &Arc<BackupDir>,
    entries: &Arc<Mutex<Vec<BackupEntry>>>,
) {
    let entries = Arc::clone(entries);
    let keep = Arc::clone(backup_dir);
    ctx.on_rollback(move |ctx| {
        let entries = Arc::clone(&entries);
        let _keep = Arc::clone(&keep);
        async move {
            let entries =
                std::mem::take(&mut *entries.lock().unwrap_or_else(|err| err.into_inner()));
            for entry in entries.into_iter().rev() {
                let result = match entry.backup {
                    Some(backup) => {
                        if let Some(parent) = entry.target.parent() {
                            let _ = tokio::fs::create_dir_all(parent).await;
                        }
                        tokio::fs::copy(&backup, &entry.target).await.map(|_| ())
                    }
                    None => match tokio::fs::remove_file(&entry.target).await {
                        Ok(()) => Ok(()),
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        Err(err) => Err(err),
                    },
                };
                if let Err(err) = result {
                    ctx.log(format!(
                        "回滚整合包文件失败 {}：{err}",
                        entry.target.display()
                    ));
                }
            }
        }
    });
}

async fn backup_paths(
    backup_dir: Arc<BackupDir>,
    entries: Arc<Mutex<Vec<BackupEntry>>>,
    paths: Vec<PathBuf>,
) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        let mut guard = entries.lock().unwrap_or_else(|err| err.into_inner());
        for path in paths {
            guard.push(backup_dir.backup(&path)?);
        }
        Ok::<(), anyhow::Error>(())
    })
    .await
    .context("备份整合包文件任务崩溃")?
}

/// 升级只允许 Minecraft 版本与加载器类型都和当前实例一致的整合包版本；加载器版本可以变化。
pub fn ensure_compatible(previous: &ModpackMetadata, pack: &Modpack) -> Result<()> {
    if previous.minecraft != pack.minecraft_version {
        bail!(
            "新整合包的 Minecraft 版本为 {}，当前实例为 {}，无法升级",
            pack.minecraft_version,
            previous.minecraft
        );
    }
    let previous_kinds: Vec<&str> = previous
        .loaders
        .iter()
        .map(|loader| loader.kind.as_str())
        .collect();
    let new_kinds: Vec<&str> = pack
        .loaders
        .iter()
        .map(|loader| loader.kind.as_str())
        .collect();
    if previous_kinds != new_kinds {
        bail!(
            "新整合包的加载器（{}）与当前实例（{}）不一致，无法升级",
            format_new_loaders(&pack.loaders),
            format_previous_loaders(&previous.loaders)
        );
    }
    Ok(())
}

fn format_new_loaders(loaders: &[ModpackLoader]) -> String {
    if loaders.is_empty() {
        return "无".to_string();
    }
    loaders
        .iter()
        .map(|loader| format!("{} {}", loader.kind.display_name(), loader.version))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn format_previous_loaders(loaders: &[MetadataLoader]) -> String {
    if loaders.is_empty() {
        return "无".to_string();
    }
    loaders
        .iter()
        .map(|loader| format!("{} {}", loader.kind, loader.version))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// 旧文件内容与旧元数据记录的摘要一致才算未被用户修改；没有摘要时保守地保留。
async fn is_unmodified(
    path: &Path,
    old_sha1: Option<&str>,
    old_sha512: Option<&str>,
) -> Result<bool> {
    if let Some(old_sha1) = old_sha1 {
        let path = path.to_path_buf();
        let old_sha1 = old_sha1.to_string();
        return tokio::task::spawn_blocking(move || {
            sha1_file(&path).map(|current| current.eq_ignore_ascii_case(&old_sha1))
        })
        .await
        .context("计算旧整合包文件摘要任务崩溃")?;
    }
    if let Some(old_sha512) = old_sha512 {
        let path = path.to_path_buf();
        let old_sha512 = old_sha512.to_string();
        return tokio::task::spawn_blocking(move || {
            sha512_file(&path).map(|current| current.eq_ignore_ascii_case(&old_sha512))
        })
        .await
        .context("计算旧整合包文件摘要任务崩溃")?;
    }
    Ok(false)
}

/// 构造覆盖升级已有整合包实例的任务图。
///
/// 在 `dmcl-install` 的加载器更新图里追加整合包步骤：先按新整合包声明更新加载器（版本
/// 变化时重新安装加载器 patch，版本相同则复用），等加载器步骤完成后再下载新清单文件
/// （覆盖同名文件）、删除旧清单里有而新清单没有的文件，最后提取新覆盖层、写入新图标
/// （有则写）与元数据。用户自己添加的文件不在旧清单里，不会被删除。
pub async fn update_modpack_task(
    options: Arc<InstallOptions>,
    version_name: String,
    pack: Arc<Modpack>,
    previous: ModpackMetadata,
) -> Result<TaskGraph<InstallOutcome>> {
    ensure_compatible(&previous, &pack)?;
    let loaders: Vec<LoaderRequest> = pack
        .loaders
        .iter()
        .map(|loader| LoaderRequest {
            kind: loader.kind,
            version: loader.version.clone(),
        })
        .collect();
    let update = LoaderUpdate {
        version_name: version_name.clone(),
        loaders,
    };
    let new_keys: HashSet<String> = pack.files.iter().map(|file| path_key(&file.path)).collect();
    let stale: Vec<(PathBuf, Option<String>, Option<String>)> = previous
        .files
        .iter()
        .filter(|file| !new_keys.contains(&path_key(Path::new(&file.path))))
        .filter_map(|file| {
            let path = safe_relative(&file.path).ok()?;
            Some((path, file.sha1.clone(), file.sha512.clone()))
        })
        .collect();
    let previous_overrides = previous.override_files.clone();
    let backup_dir = BackupDir::create()?;
    update_loaders_task_with(options, update, move |graph| {
        let step = graph.step("更新整合包");
        let downloads = graph.downloads().clone();
        let root_path = graph.options().root_path.clone();
        let reference = VersionRef::new(root_path.clone(), version_name.clone());
        let pack_download = Arc::clone(&pack);
        let backup_download = Arc::clone(&backup_dir);
        let downloaded = graph.add(
            step,
            "下载整合包文件",
            graph.start(),
            task_fn(move |_ready: Arc<()>, ctx: TaskContext| {
                let pack = Arc::clone(&pack_download);
                let downloads = downloads.clone();
                let reference = reference.clone();
                let backup_dir = Arc::clone(&backup_download);
                async move {
                    let entries = Arc::new(Mutex::new(Vec::new()));
                    register_rollback(&ctx, &backup_dir, &entries);
                    let items = download_items(&reference, &pack)?;
                    let mut targets = Vec::new();
                    for item in &items {
                        if !file_ok(&item.save_to, item.checksum.as_ref(), item.size).await {
                            targets.push(item.save_to.clone());
                        }
                    }
                    backup_paths(Arc::clone(&backup_dir), Arc::clone(&entries), targets).await?;
                    let handles = downloads.prepare(&ctx, ctx.step(), items).await?;
                    wait_downloads(handles).await
                }
            }),
        );
        let pack_write = Arc::clone(&pack);
        let root_write = root_path;
        let name_write = version_name;
        let backup_write = Arc::clone(&backup_dir);
        graph.add(
            step,
            "写入覆盖层与整合包元数据",
            downloaded,
            task_fn(move |_done: Arc<()>, ctx: TaskContext| {
                let pack = Arc::clone(&pack_write);
                let root_path = root_write.clone();
                let version_name = name_write.clone();
                let stale = stale.clone();
                let previous_overrides = previous_overrides.clone();
                let backup_dir = Arc::clone(&backup_write);
                async move {
                    let entries = Arc::new(Mutex::new(Vec::new()));
                    register_rollback(&ctx, &backup_dir, &entries);
                    let dir = version_dir(&root_path, &version_name);
                    for (relative, old_sha1, old_sha512) in stale {
                        let path = dir.join(relative);
                        let metadata = match tokio::fs::symlink_metadata(&path).await {
                            Ok(metadata) => metadata,
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(err) => {
                                return Err(err).with_context(|| {
                                    format!("无法读取旧整合包文件 {}", path.display())
                                });
                            }
                        };
                        if metadata.is_dir() {
                            continue;
                        }
                        if !is_unmodified(&path, old_sha1.as_deref(), old_sha512.as_deref()).await?
                        {
                            continue;
                        }
                        backup_paths(
                            Arc::clone(&backup_dir),
                            Arc::clone(&entries),
                            vec![path.clone()],
                        )
                        .await?;
                        tokio::fs::remove_file(&path)
                            .await
                            .with_context(|| format!("无法删除旧整合包文件 {}", path.display()))?;
                    }
                    ctx.log(format!("写入整合包覆盖层与元数据：{}", pack.name));
                    let archive_path = pack.overrides.archive.clone();
                    let roots = pack.overrides.roots.clone();
                    let override_dest = dir.clone();
                    let backup_extract = Arc::clone(&backup_dir);
                    let entries_extract = Arc::clone(&entries);
                    let override_files = tokio::task::spawn_blocking(move || {
                        let before_write = |target: &Path| {
                            let entry = backup_extract.backup(target)?;
                            entries_extract
                                .lock()
                                .unwrap_or_else(|err| err.into_inner())
                                .push(entry);
                            Ok(())
                        };
                        archive::extract_overrides(
                            &archive_path,
                            &roots,
                            &override_dest,
                            Some(&previous_overrides),
                            Some(&before_write),
                        )
                    })
                    .await
                    .context("提取整合包覆盖层任务崩溃")??;
                    if let Some(icon) = &pack.icon {
                        let logo = dir.join("logo.png");
                        backup_paths(
                            Arc::clone(&backup_dir),
                            Arc::clone(&entries),
                            vec![logo.clone()],
                        )
                        .await?;
                        tokio::fs::write(&logo, icon)
                            .await
                            .context("写入整合包图标失败")?;
                    }
                    let meta_path = metadata_path(&root_path, &version_name);
                    backup_paths(
                        Arc::clone(&backup_dir),
                        Arc::clone(&entries),
                        vec![meta_path],
                    )
                    .await?;
                    let metadata = metadata_of(&pack, override_files);
                    write_metadata(&root_path, &version_name, &metadata).await?;
                    Ok::<(), anyhow::Error>(())
                }
            }),
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use dmcl_game::GameFilesOptions;
    use dmcl_java::{JavaOption, JreAutoInstall};
    use dmcl_mcmeta::os::Arch;
    use dmcl_mcpatch::{HISTORY_FORMAT, patch_history_path};
    use dmcl_mirror::{FetchOptions, MirrorPolicy, MirrorSet, Source};
    use serde_json::json;

    use super::*;
    use crate::metadata::{MODPACK_METADATA_FORMAT, MetadataFile, read_metadata};
    use crate::model::{ModpackFormat, ModpackOrigin, Overrides};

    fn metadata(origin: Option<ModpackOrigin>) -> ModpackMetadata {
        ModpackMetadata {
            format: MODPACK_METADATA_FORMAT,
            source: ModpackFormat::Modrinth,
            name: "Pack".to_string(),
            version: Some("1.0".to_string()),
            author: None,
            minecraft: "1.20.1".to_string(),
            loaders: vec![MetadataLoader {
                kind: "fabric".to_string(),
                version: "0.15.0".to_string(),
            }],
            files: vec![MetadataFile {
                path: "mods/old.jar".to_string(),
                size: None,
                sha1: Some(crate::hash::sha1_bytes(b"old")),
                sha512: None,
                project_id: None,
                file_id: None,
            }],
            override_files: Vec::new(),
            origin,
        }
    }

    fn pack(archive: PathBuf, version: &str) -> Modpack {
        Modpack {
            format: ModpackFormat::Modrinth,
            name: "Pack".to_string(),
            version: Some(version.to_string()),
            author: None,
            minecraft_version: "1.20.1".to_string(),
            loaders: vec![ModpackLoader {
                kind: dmcl_install::LoaderKind::Fabric,
                version: "0.15.0".to_string(),
            }],
            files: Vec::new(),
            overrides: Overrides {
                archive,
                roots: vec!["overrides".to_string()],
            },
            icon: Some(vec![1, 2, 3]),
            origin: Some(ModpackOrigin {
                project_id: "project".to_string(),
                version_id: "version-2".to_string(),
                page_url: Some("https://example.com/pack".to_string()),
                icon_url: Some("https://example.com/icon.png".to_string()),
            }),
            skipped_files: 0,
        }
    }

    fn options(root: PathBuf) -> Arc<InstallOptions> {
        let source = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialOnly,
        );
        let java = Arc::new(JavaOption {
            path: PathBuf::from("/jdk"),
            major: 17,
            arch: Arch::X86_64,
        });
        Arc::new(InstallOptions::new(
            root.clone(),
            GameFilesOptions::new(source),
            java,
            JreAutoInstall::new(root.join("runtime")),
        ))
    }

    fn override_archive(dir: &Path) -> PathBuf {
        let path = dir.join("pack.zip");
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            writer
                .start_file("overrides/config/new.txt", options)
                .unwrap();
            writer.write_all(b"new").unwrap();
            writer.finish().unwrap();
        }
        std::fs::write(&path, buffer).unwrap();
        path
    }

    fn write_history(root: &Path, loader_version: &str) {
        let path = patch_history_path(root, "pack");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            serde_json::to_string(&json!({
                "format": HISTORY_FORMAT,
                "base": {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00", "type": "release", "libraries": []},
                "applied": [{
                    "id": "fabric",
                    "name": "Fabric",
                    "version": loader_version,
                    "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
                    "libraries": [{"name": format!("net.fabricmc:fabric-loader:{loader_version}")}]
                }]
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn ensure_compatible_requires_same_minecraft_and_loader_kind() {
        let previous = metadata(None);
        let archive = PathBuf::from("unused");
        let mut changed_mc = pack(archive.clone(), "2.0");
        changed_mc.minecraft_version = "1.21".to_string();
        assert!(
            format!(
                "{:#}",
                ensure_compatible(&previous, &changed_mc).unwrap_err()
            )
            .contains("Minecraft 版本")
        );

        let mut changed_kind = pack(archive.clone(), "2.0");
        changed_kind.loaders[0].kind = dmcl_install::LoaderKind::Forge;
        assert!(
            format!(
                "{:#}",
                ensure_compatible(&previous, &changed_kind).unwrap_err()
            )
            .contains("加载器")
        );

        let mut changed_version = pack(archive, "2.0");
        changed_version.loaders[0].version = "0.16.0".to_string();
        ensure_compatible(&previous, &changed_version).unwrap();
    }

    #[tokio::test]
    async fn update_removes_stale_files_keeps_user_files_and_writes_metadata() {
        let root = std::env::temp_dir().join(format!("dmcl-modpack-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = version_dir(&root, "pack");
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::write(dir.join("mods/old.jar"), b"old").unwrap();
        std::fs::write(dir.join("mods/user.jar"), b"user").unwrap();
        write_history(&root, "0.15.0");
        let archive = override_archive(&root);

        let previous = metadata(Some(ModpackOrigin {
            project_id: "project".to_string(),
            version_id: "version-1".to_string(),
            page_url: Some("https://example.com/pack".to_string()),
            icon_url: Some("https://example.com/icon.png".to_string()),
        }));
        update_modpack_task(
            options(root.clone()),
            "pack".to_string(),
            Arc::new(pack(archive, "2.0")),
            previous,
        )
        .await
        .unwrap()
        .run(|_| {})
        .await
        .unwrap();

        assert!(!dir.join("mods/old.jar").exists());
        assert!(dir.join("mods/user.jar").exists());
        assert_eq!(std::fs::read(dir.join("config/new.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read(dir.join("logo.png")).unwrap(), [1, 2, 3]);
        let metadata = read_metadata(&root, "pack").unwrap().unwrap();
        assert_eq!(metadata.version.as_deref(), Some("2.0"));
        assert_eq!(
            metadata
                .origin
                .as_ref()
                .map(|origin| origin.version_id.as_str()),
            Some("version-2")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn update_preserves_user_added_and_modified_files() {
        let root = std::env::temp_dir().join(format!(
            "dmcl-modpack-update-preserve-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = version_dir(&root, "pack");
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::create_dir_all(dir.join("config")).unwrap();
        // 旧清单文件被用户改过，不应删除。
        std::fs::write(dir.join("mods/old.jar"), b"changed").unwrap();
        // 旧覆盖层文件被用户改过，新覆盖层同名文件不应覆盖。
        std::fs::write(dir.join("config/edited.txt"), b"user").unwrap();
        // 旧覆盖层文件未修改，应更新到新版本内容。
        std::fs::write(dir.join("config/unchanged.txt"), b"old").unwrap();
        write_history(&root, "0.15.0");

        let archive = root.join("pack.zip");
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            writer
                .start_file("overrides/config/edited.txt", options)
                .unwrap();
            writer.write_all(b"new-edited").unwrap();
            writer
                .start_file("overrides/config/unchanged.txt", options)
                .unwrap();
            writer.write_all(b"new").unwrap();
            writer
                .start_file("overrides/config/added.txt", options)
                .unwrap();
            writer.write_all(b"added").unwrap();
            writer.finish().unwrap();
        }
        std::fs::write(&archive, buffer).unwrap();

        let mut previous = metadata(None);
        previous.override_files = vec![
            MetadataFile {
                path: "config/edited.txt".to_string(),
                size: None,
                sha1: Some(crate::hash::sha1_bytes(b"old-edited")),
                sha512: None,
                project_id: None,
                file_id: None,
            },
            MetadataFile {
                path: "config/unchanged.txt".to_string(),
                size: None,
                sha1: Some(crate::hash::sha1_bytes(b"old")),
                sha512: None,
                project_id: None,
                file_id: None,
            },
        ];
        update_modpack_task(
            options(root.clone()),
            "pack".to_string(),
            Arc::new(pack(archive, "2.0")),
            previous,
        )
        .await
        .unwrap()
        .run(|_| {})
        .await
        .unwrap();

        assert_eq!(std::fs::read(dir.join("mods/old.jar")).unwrap(), b"changed");
        assert_eq!(
            std::fs::read(dir.join("config/edited.txt")).unwrap(),
            b"user"
        );
        assert_eq!(
            std::fs::read(dir.join("config/unchanged.txt")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(dir.join("config/added.txt")).unwrap(),
            b"added"
        );
        let metadata = read_metadata(&root, "pack").unwrap().unwrap();
        let recorded: Vec<&str> = metadata
            .override_files
            .iter()
            .filter_map(|file| file.path.as_str().strip_prefix("config/"))
            .collect();
        assert_eq!(recorded.len(), 3);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn failed_update_rolls_back_modified_and_removed_files() {
        let root = std::env::temp_dir().join(format!(
            "dmcl-modpack-update-rollback-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = version_dir(&root, "pack");
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::write(dir.join("mods/old.jar"), b"old").unwrap();
        // logo.png 是目录，备份失败会让写入步骤在删除旧文件、写入覆盖层之后失败。
        std::fs::create_dir_all(dir.join("logo.png")).unwrap();
        write_history(&root, "0.15.0");
        let archive = override_archive(&root);

        let previous = metadata(None);
        let err = update_modpack_task(
            options(root.clone()),
            "pack".to_string(),
            Arc::new(pack(archive, "2.0")),
            previous.clone(),
        )
        .await
        .unwrap()
        .run(|_| {})
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("无法备份非普通文件"), "{err:#}");
        assert_eq!(std::fs::read(dir.join("mods/old.jar")).unwrap(), b"old");
        assert!(!dir.join("config/new.txt").exists());
        assert!(dir.join("logo.png").is_dir());
        assert_eq!(read_metadata(&root, "pack").unwrap(), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn loader_version_change_is_installed_in_the_same_update_graph() {
        let root =
            std::env::temp_dir().join(format!("dmcl-modpack-update-loader-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(version_dir(&root, "pack")).unwrap();
        write_history(&root, "0.15.0");
        let archive = override_archive(&root);
        let mut next = pack(archive, "2.0");
        next.loaders[0].version = "0.16.0".to_string();

        let graph = update_modpack_task(
            options(root.clone()),
            "pack".to_string(),
            Arc::new(next),
            metadata(None),
        )
        .await
        .unwrap();
        let names: Vec<&str> = graph
            .steps()
            .iter()
            .map(|step| step.name.as_str())
            .collect();
        assert!(names.contains(&"安装 Fabric"), "{names:?}");
        assert!(names.contains(&"更新整合包"), "{names:?}");
        assert_eq!(names.last().copied(), Some("完成"));
        drop(graph);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn incompatible_update_fails_before_touching_files() {
        let root =
            std::env::temp_dir().join(format!("dmcl-modpack-update-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = version_dir(&root, "pack");
        std::fs::create_dir_all(dir.join("mods")).unwrap();
        std::fs::write(dir.join("mods/old.jar"), b"old").unwrap();
        write_history(&root, "0.15.0");
        let archive = override_archive(&root);

        let mut next = pack(archive, "2.0");
        next.minecraft_version = "1.21".to_string();
        let err = update_modpack_task(
            options(root.clone()),
            "pack".to_string(),
            Arc::new(next),
            metadata(None),
        )
        .await
        .err()
        .expect("Minecraft 版本不一致应报错");
        assert!(format!("{err:#}").contains("Minecraft 版本"), "{err:#}");
        assert!(dir.join("mods/old.jar").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
