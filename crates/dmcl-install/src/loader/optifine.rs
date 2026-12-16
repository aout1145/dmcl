//! OptiFine 的安装（查询见 [`dmcl_mcmeta::optifine`]）。

use std::io::Cursor;
use std::sync::Arc;

use anyhow::{Context, Result};
use dmcl_download::DownloadContext;
use dmcl_game::{base_name, download_planned, PlannedFile, ResolvedVersion};
use dmcl_mcmeta::json::JsonMap;
use dmcl_mcmeta::layout::libraries_dir;
use dmcl_mcmeta::maven::lib_name_to_path;
use dmcl_mcmeta::source::McMetaSource;
use dmcl_mcmeta::vanilla::{maven_library_url, Library};
use dmcl_mcpatch::{parse_release_date, PatchRequirement, VersionJsonPatch};
use dmcl_task::{task_fn, Handle, StepId, TaskContext, TaskGraphBuilder};
use time::macros::date;
use time::Date;

use crate::archive::{has_entry, open_archive, read_entry};
use crate::io::write_safe;
use crate::options::InstallOptions;
use crate::spec::LoaderKind;

/// OptiFine 的库坐标前缀。
const OPTIFINE_LIBRARY: &str = "optifine:OptiFine";
/// launchwrapper 的库坐标前缀。
const LAUNCHWRAPPER_LIBRARY: &str = "net.minecraft:launchwrapper";

/// OptiFine 自带的 launchwrapper 从哪来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchWrapper {
    /// jar 内置的 `launchwrapper-of-<版本>.jar`，已解出到 `libraries/`。
    Bundled(String),
    /// jar 没有内置；使用 OptiFine 安装器写死的 Mojang Maven 版本。
    Maven(String),
}

/// 目标版本上的 Forge 处于哪个时代，决定 OptiFine 怎么叠加。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeMode {
    /// 没有 Forge，OptiFine 自己带 launchwrapper。
    None,
    /// 1.12.2 及以前：Forge 用 launchwrapper，OptiFine 只加 `OptiFineForgeTweaker`。
    Launchwrapper,
    /// 1.13–1.17：ModLauncher 从系统 classpath 扫描转换服务，OptiFine 作为库即可。
    ModlauncherClasspath,
    /// 1.18 及以后：ModLauncher 只从 `<gameDir>/mods` 构建 SERVICE layer，classpath
    /// 不再生效；Dacite 暂不支持自动安装这个组合。
    ModlauncherModuleLayer,
}

/// 下载 OptiFine 得到的产物：生成 patch 只需要这里的版本号、launchwrapper 来源与
/// Forge 时代。
#[derive(Debug, Clone)]
pub struct OptifineFiles {
    /// `optifine:OptiFine:<version>` 里的版本部分。
    pub library_version: String,
    /// 只有没有 Forge 时才需要；有 Forge 时为 `None`。
    pub launchwrapper: Option<LaunchWrapper>,
    /// 目标版本的 Forge 时代；决定 patch 是加库、加 tweaker 还是直接报错。
    pub forge: ForgeMode,
}

/// OptiFine 生成 patch 时写入的具体依赖：精确 Minecraft 版本；有 Forge 时还要求 Forge。
pub(crate) fn optifine_patch_requirements(
    mc_version: &str,
    has_forge: bool,
) -> Vec<PatchRequirement> {
    let mut requires = LoaderKind::OptiFine.patch_requirements(mc_version);
    if has_forge {
        requires.push(PatchRequirement::patch("forge", None));
    }
    requires
}

/// OptiFine 的冲突声明：没有配套 Forge 的 OptiFine 补丁与 Forge 冲突。
pub(crate) fn optifine_conflicts(has_forge: bool) -> Vec<PatchRequirement> {
    let mut conflicts = LoaderKind::OptiFine.patch_conflicts();
    if !has_forge {
        conflicts.push(PatchRequirement::patch("forge", None));
    }
    conflicts
}

/// 往安装图里追加 OptiFine：先下载 jar，再生成 patch。
///
/// 「下载 OptiFine」依赖版本列表、原版版本 JSON（判断 Forge 处于哪个时代）与共享的
/// `libraries/`，仍可与版本 jar、资源、Forge 安装等步骤并行。
#[expect(clippy::too_many_arguments)]
pub(crate) fn add_optifine_install(
    builder: &mut TaskGraphBuilder,
    step: StepId,
    options: Arc<InstallOptions>,
    downloads: Arc<DownloadContext>,
    version: Handle<ResolvedVersion>,
    mc_version: String,
    optifine_version: String,
    has_forge: bool,
) -> Handle<VersionJsonPatch> {
    let files = builder.add(
        step,
        "下载 OptiFine",
        version,
        task_fn({
            let mc_version = mc_version.clone();
            move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
                let options = options.clone();
                let downloads = downloads.clone();
                let mc_version = mc_version.clone();
                let optifine_version = optifine_version.clone();
                let forge = forge_mode(has_forge, version.json.release_time.as_deref());
                async move {
                    download_optifine(
                        &options,
                        &downloads,
                        &mc_version,
                        &optifine_version,
                        forge,
                        &ctx,
                    )
                    .await
                }
            }
        }),
    );

    builder.add(
        step,
        "生成 patch",
        files,
        task_fn(move |files: Arc<OptifineFiles>, ctx: TaskContext| {
            let requires = optifine_patch_requirements(&mc_version, has_forge);
            let conflicts = optifine_conflicts(has_forge);
            async move {
                let patch = install_optifine(&files, &requires, &conflicts)?;
                ctx.log(format!("已生成 OptiFine {} patch", patch.version));
                Ok(patch)
            }
        }),
    )
}

/// 下载 OptiFine jar，并确定它需要的 launchwrapper。
///
/// 只依赖 OptiFine 的版本列表与共享的 `libraries/` 目录，不碰版本 JSON，因此可以和
/// 其它下载步骤并行。`forge` 决定 patch 的形态，以及 ModLauncher 时代是否允许这个组合。
pub async fn download_optifine(
    options: &InstallOptions,
    downloads: &Arc<DownloadContext>,
    mc_version: &str,
    optifine_version: &str,
    forge: ForgeMode,
    ctx: &TaskContext,
) -> Result<OptifineFiles> {
    let listing = options
        .game
        .source
        .fetch_optifine_versions(mc_version)
        .await?;
    let entry = listing
        .into_iter()
        .find(|entry| entry.version() == optifine_version)
        .ok_or_else(|| {
            anyhow::anyhow!("Minecraft {mc_version} 没有 OptiFine 版本 {optifine_version}")
        })?;
    ensure_forge_auto_install(forge, &entry.version())?;

    let library_version = entry.library_version(mc_version);
    let path = libraries_dir(&options.root_path).join(lib_name_to_path(&format!(
        "{OPTIFINE_LIBRARY}:{library_version}"
    )));
    ctx.log(format!(
        "OptiFine {} → {}",
        entry.version(),
        base_name(&path)
    ));

    let name = if entry.filename.is_empty() {
        base_name(&path)
    } else {
        entry.filename.clone()
    };
    download_planned(
        &options.game,
        downloads,
        "OptiFine",
        vec![PlannedFile {
            url: Some(entry.download_url()),
            save_to: path.clone(),
            checksum: None,
            size: None,
            name,
        }],
        ctx,
    )
    .await?;

    let bytes = tokio::fs::read(&path)
        .await
        .with_context(|| format!("无法读取 {}", path.display()))?;
    let mut archive = open_archive(bytes)?;
    ensure_transformation_service(
        &entry.version(),
        forge,
        has_entry(
            &mut archive,
            "META-INF/services/cpw.mods.modlauncher.api.ITransformationService",
        ),
    )?;
    let bundled = if forge == ForgeMode::None {
        bundled_launchwrapper_version(&mut archive)?
    } else {
        None
    };

    let launchwrapper = match forge {
        ForgeMode::None => match bundled {
            Some(version) => {
                let inner = format!("launchwrapper-of-{version}.jar");
                let bytes = read_entry(&mut archive, &inner)?;
                let target = libraries_dir(&options.root_path).join(lib_name_to_path(&format!(
                    "{LAUNCHWRAPPER_LIBRARY}:of-{version}"
                )));
                write_safe(&target, &bytes).await?;
                ctx.log(format!("解出 {}", base_name(&target)));
                Some(LaunchWrapper::Bundled(version))
            }
            None => {
                // 老版 OptiFine 不自带 launchwrapper：官方安装器把要用的版本写死在
                // `optifine/Installer.class` 里，1.7 / 1.12 随构建而变。
                let version = launchwrapper_version_from_installer(&mut archive)?;
                let relative = lib_name_to_path(&format!("{LAUNCHWRAPPER_LIBRARY}:{version}"));
                let save_to = libraries_dir(&options.root_path).join(&relative);
                ctx.log(format!("下载 launchwrapper {version}"));
                download_planned(
                    &options.game,
                    downloads,
                    "launchwrapper",
                    vec![PlannedFile {
                        url: Some(maven_library_url(&relative)),
                        save_to,
                        checksum: None,
                        size: None,
                        name: base_name(&relative),
                    }],
                    ctx,
                )
                .await?;
                Some(LaunchWrapper::Maven(version))
            }
        },
        ForgeMode::Launchwrapper => {
            ctx.log("Forge 已提供 launchwrapper，跳过 OptiFine 自带的版本");
            None
        }
        ForgeMode::ModlauncherClasspath => None,
        ForgeMode::ModlauncherModuleLayer => unreachable!("1.18+ 的 Forge 已在下载前被拒绝"),
    };

    Ok(OptifineFiles {
        library_version,
        launchwrapper,
        forge,
    })
}

/// Forge 从 1.13 起改用 ModLauncher；1.13 正式版发布于 2018-07-18。
const FORGE_MODLAUNCHER_SINCE: Date = date!(2018 - 07 - 18);

/// 1.18 起 ModLauncher 改为只从 `<gameDir>/mods` 构建 SERVICE layer；
/// 1.18 正式版发布于 2021-11-30。
const FORGE_MODLAUNCHER_MODULE_LAYER_SINCE: Date = date!(2021 - 11 - 30);

/// 目标版本上的 Forge 处于哪个时代。
///
/// 发布时间缺失或无法解析时按 1.13 之前的旧式组合处理：宁可放过 launchwrapper，
/// 也不把一个可能可用的组合误判成不支持。
fn forge_mode(has_forge: bool, release_time: Option<&str>) -> ForgeMode {
    if !has_forge {
        return ForgeMode::None;
    }
    let Some(date) = release_time.and_then(parse_release_date) else {
        return ForgeMode::Launchwrapper;
    };
    if date < FORGE_MODLAUNCHER_SINCE {
        ForgeMode::Launchwrapper
    } else if date < FORGE_MODLAUNCHER_MODULE_LAYER_SINCE {
        ForgeMode::ModlauncherClasspath
    } else {
        ForgeMode::ModlauncherModuleLayer
    }
}

/// 1.18 起 Forge 不再从 classpath 找 OptiFine，Dacite 也没有自动落地 mods 的路径，
/// 因此这种组合在下载前就拒绝。
fn ensure_forge_auto_install(forge: ForgeMode, optifine_version: &str) -> Result<()> {
    if forge == ForgeMode::ModlauncherModuleLayer {
        anyhow::bail!(
            "Dacite 暂不支持自动安装 OptiFine {optifine_version} + Forge 1.18 及以上；\nForge 1.18 起只从 mods 目录加载 OptiFine"
        );
    }
    Ok(())
}

/// 1.13–1.17 的 Forge 从系统 classpath 扫描转换服务；没有
/// `META-INF/services/cpw.mods.modlauncher.api.ITransformationService` 的 OptiFine
/// （1.13.x、1.14.4 F2/F3）装了也不会生效，直接报错。
fn ensure_transformation_service(
    optifine_version: &str,
    forge: ForgeMode,
    has_service: bool,
) -> Result<()> {
    if forge == ForgeMode::ModlauncherClasspath && !has_service {
        anyhow::bail!("OptiFine {optifine_version} 不支持与 Forge 同时安装");
    }
    Ok(())
}

/// 生成 OptiFine 的 patch。
///
/// * 没有 Forge：加 OptiFine + launchwrapper，主类改成 launchwrapper 的 `Launch`；
/// * Forge ≤ 1.12.2：Forge 提供 launchwrapper，只加 OptiFine 库和
///   `OptiFineForgeTweaker`；
/// * Forge 1.13–1.17：只加 OptiFine 库，让 ModLauncher 从 classpath 发现转换服务；
/// * Forge 1.18+：不支持自动安装，直接报错。
///
/// 真正的合并与写盘由安装图最后的「完成」步骤统一处理。
pub fn install_optifine(
    files: &OptifineFiles,
    requires: &[PatchRequirement],
    conflicts: &[PatchRequirement],
) -> Result<VersionJsonPatch> {
    let mut libraries = vec![Library {
        name: format!("{OPTIFINE_LIBRARY}:{}", files.library_version),
        ..Default::default()
    }];
    let mut tweakers = Vec::new();
    let main_class = match files.forge {
        ForgeMode::ModlauncherModuleLayer => anyhow::bail!(
            "Dacite 暂不支持自动安装 OptiFine {} + Forge 1.18 及以上；\
             Forge 1.18 起只从 mods 目录加载 OptiFine",
            files.library_version
        ),
        ForgeMode::ModlauncherClasspath => None,
        ForgeMode::Launchwrapper => {
            tweakers.push("optifine.OptiFineForgeTweaker".to_string());
            None
        }
        ForgeMode::None => {
            if let Some(launchwrapper) = &files.launchwrapper {
                let name = match launchwrapper {
                    LaunchWrapper::Bundled(version) => {
                        format!("{LAUNCHWRAPPER_LIBRARY}:of-{version}")
                    }
                    LaunchWrapper::Maven(version) => format!("{LAUNCHWRAPPER_LIBRARY}:{version}"),
                };
                libraries.push(Library {
                    name,
                    ..Default::default()
                });
            }
            tweakers.push("optifine.OptiFineTweaker".to_string());
            Some("net.minecraft.launchwrapper.Launch".to_string())
        }
    };

    Ok(VersionJsonPatch {
        id: LoaderKind::OptiFine.as_str().to_string(),
        name: LoaderKind::OptiFine.display_name().to_string(),
        version: files.library_version.clone(),
        libraries,
        tweakers,
        main_class,
        kind: None,
        release_time: None,
        arguments: None,
        requires: requires.to_vec(),
        conflicts: conflicts.to_vec(),
        extra: JsonMap::new(),
    })
}

/// 从 OptiFine jar 里读内置的 launchwrapper 版本；没有内置时返回 `None`。
///
/// 优先读 `launchwrapper-of.txt`（内容是 `2.2` 这种），没有时退回扫描
/// `launchwrapper-of-<version>.jar` 的条目名。
fn bundled_launchwrapper_version(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
) -> Result<Option<String>> {
    if has_entry(archive, "launchwrapper-of.txt") {
        let text = read_entry(archive, "launchwrapper-of.txt")?;
        let version = String::from_utf8_lossy(&text).trim().to_string();
        if !version.is_empty() {
            validate_launchwrapper_version(&version)?;
            return Ok(Some(version));
        }
    }

    let names: Vec<String> = archive
        .file_names()
        .filter_map(|name| name.ok().map(|name| name.into_owned()))
        .collect();
    for name in names {
        if let Some(version) = name
            .strip_prefix("launchwrapper-of-")
            .and_then(|rest| rest.strip_suffix(".jar"))
        {
            validate_launchwrapper_version(version)?;
            return Ok(Some(version.to_string()));
        }
    }
    Ok(None)
}

/// 读老版 OptiFine 安装器里写死的 launchwrapper 版本。
///
/// 这些安装器把 `net.minecraft:launchwrapper:<版本>` 作为字符串常量放进
/// `optifine/Installer.class` 的常量池；版本随构建而变（1.7 或 1.12），没有别的
/// 数据源。新版 jar 已改为内置 `launchwrapper-of`，不会走到这里。
fn launchwrapper_version_from_installer(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
) -> Result<String> {
    const NEEDLE: &[u8] = b"net.minecraft:launchwrapper:";
    let bytes = read_entry(archive, "optifine/Installer.class")
        .context("OptiFine jar 里没有 optifine/Installer.class，无法确定 launchwrapper 版本")?;
    let start = bytes
        .windows(NEEDLE.len())
        .position(|window| window == NEEDLE)
        .ok_or_else(|| anyhow::anyhow!("OptiFine 安装器里没有写死 launchwrapper 版本"))?
        + NEEDLE.len();
    let tail = &bytes[start..];
    let len = tail
        .iter()
        .take_while(|byte| byte.is_ascii_digit() || **byte == b'.')
        .count();
    let version = std::str::from_utf8(&tail[..len])
        .context("OptiFine 安装器里的 launchwrapper 版本不是 UTF-8")?
        .trim_end_matches('.');
    validate_launchwrapper_version(version)?;
    Ok(version.to_string())
}

/// launchwrapper 版本会拼进库路径，不能让文件名里的 `..` / 分隔符逃出目录。
fn validate_launchwrapper_version(version: &str) -> Result<()> {
    if version.is_empty()
        || !version
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    {
        anyhow::bail!("OptiFine jar 里的 launchwrapper 版本不安全：{version}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcpatch::VersionJson;

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            for (name, data) in files {
                let options: zip::write::FileOptions<'_, '_, ()> =
                    zip::write::FileOptions::default();
                writer.start_file(*name, options).unwrap();
                std::io::Write::write_all(&mut writer, data).unwrap();
            }
            writer.finish().unwrap();
        }
        buffer
    }

    #[test]
    fn bundled_launchwrapper_version_prefers_the_text_file() {
        let inner = zip_of(&[("README", b"x")]);
        let bytes = zip_of(&[
            ("launchwrapper-of.txt", b"2.2\n"),
            ("launchwrapper-of-9.9.jar", &inner),
        ]);
        let mut archive = open_archive(bytes).unwrap();
        assert_eq!(
            bundled_launchwrapper_version(&mut archive).unwrap(),
            Some("2.2".to_string())
        );
    }

    #[test]
    fn bundled_launchwrapper_version_falls_back_to_the_inner_jar_name() {
        let inner = zip_of(&[("README", b"x")]);
        let bytes = zip_of(&[("launchwrapper-of-2.3.jar", &inner)]);
        let mut archive = open_archive(bytes).unwrap();
        assert_eq!(
            bundled_launchwrapper_version(&mut archive).unwrap(),
            Some("2.3".to_string())
        );
    }

    #[test]
    fn unsafe_bundled_launchwrapper_versions_are_rejected() {
        let bytes = zip_of(&[("launchwrapper-of.txt", b"../2.2\n")]);
        let mut archive = open_archive(bytes).unwrap();
        assert!(bundled_launchwrapper_version(&mut archive).is_err());
    }

    #[test]
    fn missing_bundled_launchwrapper_is_not_an_error() {
        let bytes = zip_of(&[("README", b"x")]);
        let mut archive = open_archive(bytes).unwrap();
        assert_eq!(bundled_launchwrapper_version(&mut archive).unwrap(), None);
    }

    #[test]
    fn installer_constant_gives_the_launchwrapper_version() {
        let installer = b"\xca\xfe\xba\xbenet.minecraft:launchwrapper:1.7\x00\x01";
        let bytes = zip_of(&[("optifine/Installer.class", installer)]);
        let mut archive = open_archive(bytes).unwrap();
        assert_eq!(
            launchwrapper_version_from_installer(&mut archive).unwrap(),
            "1.7"
        );
    }

    #[test]
    fn installer_without_the_launchwrapper_constant_is_rejected() {
        let bytes = zip_of(&[("optifine/Installer.class", b"no constant here")]);
        let mut archive = open_archive(bytes).unwrap();
        assert!(launchwrapper_version_from_installer(&mut archive).is_err());
    }

    #[test]
    fn forge_mode_follows_the_minecraft_release_date() {
        assert_eq!(
            forge_mode(true, Some("2018-07-17")),
            ForgeMode::Launchwrapper
        );
        assert_eq!(
            forge_mode(true, Some("2018-07-18")),
            ForgeMode::ModlauncherClasspath
        );
        assert_eq!(
            forge_mode(true, Some("2021-11-29T00:00:00+00:00")),
            ForgeMode::ModlauncherClasspath
        );
        assert_eq!(
            forge_mode(true, Some("2021-11-30")),
            ForgeMode::ModlauncherModuleLayer
        );
        assert_eq!(forge_mode(false, Some("2021-11-30")), ForgeMode::None);
        // 发布时间缺失或无法解析时按旧式组合处理。
        assert_eq!(forge_mode(true, None), ForgeMode::Launchwrapper);
        assert_eq!(forge_mode(true, Some("不是时间")), ForgeMode::Launchwrapper);
    }

    #[test]
    fn modlauncher_classpath_needs_the_transformation_service() {
        assert!(ensure_transformation_service(
            "1.16.5_HD_U_G8",
            ForgeMode::ModlauncherClasspath,
            false
        )
        .is_err());
        assert!(ensure_transformation_service(
            "1.16.5_HD_U_G8",
            ForgeMode::ModlauncherClasspath,
            true
        )
        .is_ok());
        // 1.13 之前的 Forge 仍走 launchwrapper，不需要转换服务。
        assert!(
            ensure_transformation_service("1.12.2_HD_U_E3", ForgeMode::Launchwrapper, false)
                .is_ok()
        );
        // 没有 Forge 时不受影响。
        assert!(ensure_transformation_service("1.16.5_HD_U_G8", ForgeMode::None, false).is_ok());
    }

    #[test]
    fn forge_1_18_and_later_cannot_be_auto_installed() {
        assert!(
            ensure_forge_auto_install(ForgeMode::ModlauncherModuleLayer, "1.18.2_HD_U_H4").is_err()
        );
        assert!(
            ensure_forge_auto_install(ForgeMode::ModlauncherClasspath, "1.16.5_HD_U_G8").is_ok()
        );
        assert!(ensure_forge_auto_install(ForgeMode::Launchwrapper, "1.12.2_HD_U_E3").is_ok());
        assert!(ensure_forge_auto_install(ForgeMode::None, "1.19_HD_U_H8").is_ok());
    }

    #[test]
    fn unsafe_launchwrapper_versions_are_rejected() {
        assert!(validate_launchwrapper_version("2.2").is_ok());
        assert!(validate_launchwrapper_version("../2.2").is_err());
        assert!(validate_launchwrapper_version("2/2").is_err());
    }

    #[test]
    fn vanilla_optifine_uses_launchwrapper_and_the_tweaker() {
        let mut json: VersionJson = serde_json::from_str(
            r#"{
                "id": "1.19",
                "mainClass": "net.minecraft.client.main.Main",
                "minecraftArguments": "--username ${auth_player_name}",
                "libraries": [{"name": "net.sf.jopt-simple:jopt-simple:5.0.4"}]
            }"#,
        )
        .unwrap();
        let files = OptifineFiles {
            library_version: "1.19_HD_U_H8".to_string(),
            launchwrapper: Some(LaunchWrapper::Bundled("2.2".to_string())),
            forge: ForgeMode::None,
        };

        let patch = install_optifine(
            &files,
            &optifine_patch_requirements("1.19", files.forge != ForgeMode::None),
            &optifine_conflicts(files.forge != ForgeMode::None),
        )
        .unwrap();
        assert_eq!(
            patch.requires,
            vec![dmcl_mcpatch::PatchRequirement::minecraft_equals("1.19")]
        );
        assert!(dmcl_mcpatch::requires_patch(&patch.conflicts, "forge"));
        json.apply_patch(&patch).unwrap();

        assert_eq!(
            json.version.main_class.as_deref(),
            Some("net.minecraft.launchwrapper.Launch")
        );
        assert!(json
            .version
            .libraries
            .iter()
            .any(|library| library.name == "optifine:OptiFine:1.19_HD_U_H8"));
        assert!(json
            .version
            .libraries
            .iter()
            .any(|library| library.name == "net.minecraft:launchwrapper:of-2.2"));
        // 原有库原样保留，只在后面追加 OptiFine 的库。
        assert!(json
            .version
            .libraries
            .iter()
            .any(|library| library.name == "net.sf.jopt-simple:jopt-simple:5.0.4"));
        assert_eq!(
            json.version.minecraft_arguments.as_deref(),
            Some("--username ${auth_player_name} --tweakClass optifine.OptiFineTweaker")
        );
        assert!(json.version.arguments.is_none());
    }

    #[test]
    fn vanilla_optifine_can_use_the_installer_launchwrapper_version() {
        let mut json: VersionJson = serde_json::from_str(
            r#"{
                "id": "1.12.2",
                "mainClass": "net.minecraft.client.main.Main",
                "minecraftArguments": "--username ${auth_player_name}"
            }"#,
        )
        .unwrap();
        let files = OptifineFiles {
            library_version: "1.12.2_HD_U_E3".to_string(),
            launchwrapper: Some(LaunchWrapper::Maven("1.7".to_string())),
            forge: ForgeMode::None,
        };

        let patch = install_optifine(
            &files,
            &optifine_patch_requirements("1.12.2", files.forge != ForgeMode::None),
            &optifine_conflicts(files.forge != ForgeMode::None),
        )
        .unwrap();
        json.apply_patch(&patch).unwrap();

        assert_eq!(
            json.version.main_class.as_deref(),
            Some("net.minecraft.launchwrapper.Launch")
        );
        assert!(json
            .version
            .libraries
            .iter()
            .any(|library| library.name == "optifine:OptiFine:1.12.2_HD_U_E3"));
        assert!(json
            .version
            .libraries
            .iter()
            .any(|library| library.name == "net.minecraft:launchwrapper:1.7"));
    }

    #[test]
    fn forge_optifine_on_launchwrapper_adds_the_forge_tweaker() {
        let mut json: VersionJson = serde_json::from_str(
            r#"{
                "id": "1.12.2-forge",
                "mainClass": "net.minecraft.launchwrapper.Launch",
                "minecraftArguments": "--username ${auth_player_name}"
            }"#,
        )
        .unwrap();
        let files = OptifineFiles {
            library_version: "1.12.2_HD_U_E3".to_string(),
            launchwrapper: None,
            forge: ForgeMode::Launchwrapper,
        };

        let patch = install_optifine(
            &files,
            &optifine_patch_requirements("1.12.2", files.forge != ForgeMode::None),
            &optifine_conflicts(files.forge != ForgeMode::None),
        )
        .unwrap();
        assert!(dmcl_mcpatch::requires_patch(&patch.requires, "forge"));
        assert!(!dmcl_mcpatch::requires_patch(&patch.conflicts, "forge"));
        json.apply_patch(&patch).unwrap();

        assert_eq!(
            json.version.main_class.as_deref(),
            Some("net.minecraft.launchwrapper.Launch")
        );
        assert!(json
            .version
            .libraries
            .iter()
            .any(|library| library.name == "optifine:OptiFine:1.12.2_HD_U_E3"));
        assert_eq!(
            json.version.minecraft_arguments.as_deref(),
            Some("--username ${auth_player_name} --tweakClass optifine.OptiFineForgeTweaker")
        );
    }

    #[test]
    fn forge_optifine_on_modlauncher_classpath_adds_only_the_library() {
        let mut json: VersionJson = serde_json::from_str(
            r#"{
                "id": "1.16.5-forge",
                "mainClass": "cpw.mods.modlauncher.Launcher",
                "arguments": {"game": ["--launchTarget", "fmlclient"]}
            }"#,
        )
        .unwrap();
        let files = OptifineFiles {
            library_version: "1.16.5_HD_U_G8".to_string(),
            launchwrapper: None,
            forge: ForgeMode::ModlauncherClasspath,
        };

        let patch = install_optifine(
            &files,
            &optifine_patch_requirements("1.16.5", files.forge != ForgeMode::None),
            &optifine_conflicts(files.forge != ForgeMode::None),
        )
        .unwrap();
        json.apply_patch(&patch).unwrap();

        assert_eq!(
            json.version.main_class.as_deref(),
            Some("cpw.mods.modlauncher.Launcher")
        );
        assert!(json
            .version
            .libraries
            .iter()
            .any(|library| library.name == "optifine:OptiFine:1.16.5_HD_U_G8"));
        assert!(!json
            .version
            .libraries
            .iter()
            .any(|library| library.name.starts_with("net.minecraft:launchwrapper")));

        // 只加库：不改游戏参数，也不加 tweaker。
        let game = json
            .version
            .arguments
            .as_ref()
            .unwrap()
            .game
            .as_ref()
            .unwrap();
        assert_eq!(game.len(), 2);
    }

    #[test]
    fn forge_1_18_and_later_reject_optifine() {
        let files = OptifineFiles {
            library_version: "1.18.2_HD_U_H4".to_string(),
            launchwrapper: None,
            forge: ForgeMode::ModlauncherModuleLayer,
        };

        assert!(install_optifine(
            &files,
            &optifine_patch_requirements("1.18.2", true),
            &optifine_conflicts(true),
        )
        .is_err());
    }
}
