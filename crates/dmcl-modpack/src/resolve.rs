//! 把格式无关的清单模型解析成完整的 `Modpack`，并处理本地归档入口。

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Context, Result, bail};
use dmcl_content::{ProjectRef, ProjectSummary, ProjectVersion, ProviderId, Providers};

use crate::archive;
use crate::format::{parse_curseforge, parse_modrinth};
use crate::loader;
use crate::model::{
    LoaderRef, ManifestFile, Modpack, ModpackFile, ModpackFormat, ModpackLoader, ModpackManifest,
    Overrides, non_empty_trimmed,
};
use crate::paths::{forward_path, path_key, safe_relative};

/// 解析本地 `.mrpack` 或 CurseForge 整合包 zip。
///
/// 解析阶段只做校验与 CurseForge 文件查询，不创建任何实例目录；CurseForge 文件下载需要的
/// `x-api-key` 从 `providers` 的下载请求头获取并写入下载项。
pub async fn resolve_local(path: impl AsRef<Path>, providers: &Providers) -> Result<Modpack> {
    let archive_path = dmcl_mcmeta::layout::absolute(path.as_ref());
    let read_path = archive_path.clone();
    let detected = tokio::task::spawn_blocking(move || archive::read_manifest(&read_path))
        .await
        .context("读取整合包任务崩溃")??;

    let manifest = match detected {
        Some((ModpackFormat::Modrinth, text)) => parse_modrinth(&archive_path, &text)?,
        Some((ModpackFormat::CurseForge, text)) => parse_curseforge(&archive_path, &text)?,
        None => bail!(
            "不是受支持的整合包：{} 里缺少 modrinth.index.json 或 manifest.json",
            archive_path.display()
        ),
    };
    resolve_manifest(manifest, providers).await
}

/// 把统一的清单模型解析成可安装的 [`Modpack`]：加载器归一化、路径校验、平台文件查询。
pub(crate) async fn resolve_manifest(
    manifest: ModpackManifest,
    providers: &Providers,
) -> Result<Modpack> {
    let loaders = resolve_loaders(&manifest.loaders, &manifest.minecraft_version)?;
    let overrides_roots = manifest
        .overrides_roots
        .iter()
        .map(|raw| {
            let raw = raw.trim().trim_end_matches('/');
            let path = safe_relative(raw)
                .with_context(|| format!("整合包 overrides 目录不合法：{raw}"))?;
            Ok(forward_path(&path))
        })
        .collect::<Result<Vec<_>>>()?;

    let name = manifest.name.trim();
    let name = if name.is_empty() {
        "未命名整合包".to_string()
    } else {
        name.to_string()
    };
    let (platform, icon) = tokio::join!(
        load_platform_context(&manifest, providers),
        load_modpack_icon(&manifest, providers, &name),
    );
    let platform = platform?;

    let mut files = Vec::new();
    let mut seen = BTreeSet::new();
    let mut problems = Vec::new();
    for entry in manifest.files {
        match entry {
            ManifestFile::Direct {
                path: raw_path,
                urls,
                sha1,
                sha512,
                size,
            } => {
                let path = safe_relative(&raw_path)
                    .with_context(|| format!("整合包文件路径不合法：{raw_path}"))?;
                if !seen.insert(path_key(&path)) {
                    bail!("整合包文件路径重复：{raw_path}");
                }
                let urls: Vec<String> = urls
                    .into_iter()
                    .filter(|url| !url.trim().is_empty())
                    .collect();
                if urls.is_empty() {
                    bail!("整合包文件 {raw_path} 没有下载地址");
                }
                files.push(ModpackFile {
                    path,
                    urls,
                    sha1,
                    sha512,
                    size,
                    headers: Vec::new(),
                    project_id: None,
                    file_id: None,
                });
            }
            ManifestFile::CurseForge {
                project_id,
                file_id,
            } => match resolve_curseforge_file(project_id, file_id, &platform) {
                Ok(file) => {
                    let raw_path = forward_path(&file.path);
                    if !seen.insert(path_key(&file.path)) {
                        bail!("整合包目标文件路径重复：{raw_path}");
                    }
                    files.push(file);
                }
                Err(problem) => problems.push(problem),
            },
        }
    }

    if !problems.is_empty() {
        bail!(
            "CurseForge 整合包有 {} 个文件无法自动下载：\n  - {}",
            problems.len(),
            problems.join("\n  - ")
        );
    }

    Ok(Modpack {
        format: manifest.format,
        name,
        version: non_empty_trimmed(manifest.version),
        author: non_empty_trimmed(manifest.author),
        minecraft_version: manifest.minecraft_version.trim().to_string(),
        loaders,
        files,
        overrides: Overrides {
            archive: manifest.archive,
            roots: overrides_roots,
        },
        icon,
        origin: None,
        skipped_files: manifest.skipped_files,
    })
}

fn resolve_loaders(loaders: &[LoaderRef], minecraft_version: &str) -> Result<Vec<ModpackLoader>> {
    let mut resolved = Vec::new();
    for loader in loaders {
        let (kind, version) = loader::resolve(&loader.name, minecraft_version, &loader.version)?;
        resolved.push(ModpackLoader { kind, version });
    }
    if resolved.len() > 1 {
        bail!("整合包同时声明了多个加载器，无法自动安装");
    }
    Ok(resolved)
}

/// CurseForge 文件解析所需的批量查询结果与下载请求头。
struct PlatformContext {
    headers: Vec<(String, String)>,
    versions: HashMap<(ProjectRef, String), ProjectVersion>,
    projects: HashMap<ProjectRef, ProjectSummary>,
}

/// 获取平台项目图标；识别失败或离线时按无图标处理。
async fn load_modpack_icon(
    manifest: &ModpackManifest,
    providers: &Providers,
    name: &str,
) -> Option<Vec<u8>> {
    let provider = match manifest.format {
        ModpackFormat::Modrinth => ProviderId::Modrinth,
        ModpackFormat::CurseForge => ProviderId::CurseForge,
    };
    providers
        .modpack_icon(provider, &manifest.archive, name)
        .await
        .ok()
        .flatten()
}

async fn load_platform_context(
    manifest: &ModpackManifest,
    providers: &Providers,
) -> Result<PlatformContext> {
    let requests: Vec<(u64, u64)> = manifest
        .files
        .iter()
        .filter_map(|entry| match entry {
            ManifestFile::CurseForge {
                project_id,
                file_id,
            } => Some((*project_id, *file_id)),
            ManifestFile::Direct { .. } => None,
        })
        .collect();
    if requests.is_empty() {
        return Ok(PlatformContext {
            headers: Vec::new(),
            versions: HashMap::new(),
            projects: HashMap::new(),
        });
    }

    if !providers.ids().contains(&ProviderId::CurseForge) {
        bail!("解析 CurseForge 整合包需要 CurseForge API key（未启用 CurseForge 内容源）");
    }
    let headers = providers.download_headers(ProviderId::CurseForge)?;

    let mut project_ids = BTreeSet::new();
    for &(project_id, _) in &requests {
        project_ids.insert(project_id);
    }
    let version_requests: Vec<(ProjectRef, String)> = requests
        .iter()
        .map(|&(project_id, file_id)| {
            (
                ProjectRef::new(ProviderId::CurseForge, project_id.to_string()),
                file_id.to_string(),
            )
        })
        .collect();
    let versions = providers
        .versions(&version_requests)
        .await
        .context("无法查询 CurseForge 文件信息")?;
    let refs: Vec<ProjectRef> = project_ids
        .iter()
        .map(|id| ProjectRef::new(ProviderId::CurseForge, id.to_string()))
        .collect();
    let projects = providers
        .projects(&refs)
        .await
        .context("无法查询 CurseForge 项目信息")?;

    Ok(PlatformContext {
        headers,
        versions,
        projects,
    })
}

/// 解析清单里的一个 CurseForge 文件；可归因于该文件的问题返回错误文本，稍后统一列出。
fn resolve_curseforge_file(
    project_id: u64,
    file_id: u64,
    context: &PlatformContext,
) -> std::result::Result<ModpackFile, String> {
    let project_ref = ProjectRef::new(ProviderId::CurseForge, project_id.to_string());
    let file_id_text = file_id.to_string();
    let Some(version) = context
        .versions
        .get(&(project_ref.clone(), file_id_text.clone()))
    else {
        return Err(format!(
            "项目 {project_id} / 文件 {file_id}：文件不存在或不属于该项目"
        ));
    };
    let Some(file) = version.primary_file() else {
        return Err(format!(
            "项目 {project_id} / 文件 {file_id}：没有可下载的文件"
        ));
    };
    let Some(url) = file.url.as_deref().filter(|url| !url.trim().is_empty()) else {
        return Err(format!(
            "项目 {project_id} / 文件 {file_id}：{}（作者禁止第三方分发）",
            file.filename
        ));
    };
    let Some(project) = context.projects.get(&project_ref) else {
        return Err(format!(
            "项目 {project_id} / 文件 {file_id}：无法确定文件目录（项目不存在或类别不受支持）"
        ));
    };
    let dir = project.kind.dir();
    let raw_path = format!("{dir}/{}", file.filename);
    let path = safe_relative(&raw_path).map_err(|_| {
        format!(
            "项目 {project_id} / 文件 {file_id}：文件名不合法：{}",
            file.filename
        )
    })?;
    Ok(ModpackFile {
        path,
        urls: vec![url.to_string()],
        sha1: non_empty_trimmed(file.sha1.clone()),
        sha512: non_empty_trimmed(file.sha512.clone()),
        size: (file.size > 0).then_some(file.size),
        headers: context.headers.clone(),
        project_id: Some(project_id.to_string()),
        file_id: Some(file_id_text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModpackFormat;
    use dmcl_mirror::{FetchOptions, MirrorPolicy, MirrorSet, Source};
    use std::io::{Cursor, Write};
    use std::path::PathBuf;

    fn providers() -> Providers {
        let source = Source::new(
            FetchOptions::default(),
            MirrorSet::new(Vec::new()),
            MirrorPolicy::OfficialOnly,
        );
        Providers::new(source, None)
    }

    fn modrinth_manifest(file: &str) -> ModpackManifest {
        let json = format!(
            r#"{{"formatVersion":1,"game":"minecraft","name":"示例整合包","versionId":"1.0",
                "dependencies":{{"minecraft":"1.20.1","fabric-loader":"0.15.0"}},"files":[{file}]}}"#
        );
        parse_modrinth(Path::new("x.mrpack"), &json).unwrap()
    }

    #[tokio::test]
    async fn modrinth_manifest_resolves_into_the_unified_model() {
        let manifest = modrinth_manifest(
            r#"{"path":"mods/a.jar","hashes":{"sha1":"aa","sha512":"bb"},"env":{"client":"required"},"downloads":["https://cdn.example/a.jar"],"fileSize":10},
               {"path":"mods/b.jar","hashes":{},"env":{"client":"optional"},"downloads":["https://cdn.example/b.jar"],"fileSize":0},
               {"path":"mods/server.jar","hashes":{},"env":{"client":"unsupported"},"downloads":["https://cdn.example/s.jar"],"fileSize":1}"#,
        );
        let modpack = resolve_manifest(manifest, &providers()).await.unwrap();
        assert_eq!(modpack.format, ModpackFormat::Modrinth);
        assert_eq!(modpack.name, "示例整合包");
        assert_eq!(modpack.version.as_deref(), Some("1.0"));
        assert_eq!(modpack.minecraft_version, "1.20.1");
        assert_eq!(modpack.loaders.len(), 1);
        assert_eq!(modpack.loaders[0].kind, dmcl_install::LoaderKind::Fabric);
        assert_eq!(modpack.files.len(), 2);
        assert_eq!(modpack.skipped_files, 1);
        assert_eq!(modpack.files[0].path, PathBuf::from("mods/a.jar"));
        assert_eq!(modpack.files[0].sha1.as_deref(), Some("aa"));
        assert_eq!(modpack.files[1].path, PathBuf::from("mods/b.jar"));
        assert_eq!(
            modpack.overrides.roots,
            vec!["overrides".to_string(), "client-overrides".to_string()]
        );
    }

    #[tokio::test]
    async fn modrinth_rejects_duplicate_and_unsafe_paths() {
        let dup = modrinth_manifest(
            r#"{"path":"mods/a.jar","downloads":["u"]},{"path":"Mods/A.jar","downloads":["u"]}"#,
        );
        assert!(resolve_manifest(dup, &providers()).await.is_err());
        let unsafe_path = modrinth_manifest(r#"{"path":"../escape","downloads":["u"]}"#);
        assert!(resolve_manifest(unsafe_path, &providers()).await.is_err());
        let no_url = modrinth_manifest(r#"{"path":"mods/a.jar","downloads":[]}"#);
        assert!(resolve_manifest(no_url, &providers()).await.is_err());
    }

    #[test]
    fn modrinth_parser_rejects_bad_format_and_games() {
        let base = |extra: &str| -> String {
            format!(
                r#"{{"formatVersion":{extra},"game":"minecraft","name":"x","versionId":"1",
                    "dependencies":{{"minecraft":"1.20.1"}},"files":[]}}"#
            )
        };
        assert!(parse_modrinth(Path::new("x"), &base("2")).is_err());
        assert!(
            parse_modrinth(
                Path::new("x"),
                r#"{"formatVersion":1,"game":"other","name":"x","dependencies":{"minecraft":"1.20.1"}}"#
            )
            .is_err()
        );
        assert!(
            parse_modrinth(
                Path::new("x"),
                r#"{"formatVersion":1,"game":"minecraft","name":"x","dependencies":{}}"#
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn loaders_are_normalized_and_unsupported_ones_rejected() {
        let with_loader = |name: &str, version: &str| {
            let json = format!(
                r#"{{"formatVersion":1,"game":"minecraft","name":"x","versionId":"1",
                    "dependencies":{{"minecraft":"1.20.1","{name}":"{version}"}},"files":[]}}"#
            );
            parse_modrinth(Path::new("x"), &json).unwrap()
        };
        let forge = resolve_manifest(with_loader("forge", "47.2.0"), &providers())
            .await
            .unwrap();
        assert_eq!(forge.loaders[0].kind, dmcl_install::LoaderKind::Forge);
        assert_eq!(forge.loaders[0].version, "1.20.1-47.2.0");
        let quilt = with_loader("quilt-loader", "0.20.0");
        assert!(resolve_manifest(quilt, &providers()).await.is_err());
        let unknown = with_loader("something", "1.0");
        assert!(resolve_manifest(unknown, &providers()).await.is_err());
    }

    #[tokio::test]
    async fn resolve_local_reads_modrinth_archive() {
        let dir = std::env::temp_dir().join(format!("dmcl-modpack-archive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            writer.start_file("modrinth.index.json", options).unwrap();
            writer
                .write_all(
                    br#"{"formatVersion":1,"game":"minecraft","name":"Pack","versionId":"1",
                        "dependencies":{"minecraft":"1.20.1"},"files":[]}"#,
                )
                .unwrap();
            writer.finish().unwrap();
        }
        std::fs::write(&path, buffer).unwrap();
        let modpack = resolve_local(&path, &providers()).await.unwrap();
        assert_eq!(modpack.name, "Pack");
        assert_eq!(modpack.format, ModpackFormat::Modrinth);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
