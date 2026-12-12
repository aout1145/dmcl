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
use dmcl_mcpatch::VersionJsonPatch;
use dmcl_task::{task_fn, Handle, StepId, TaskContext, TaskGraphBuilder};
use time::macros::date;
use time::Date;

use crate::archive::{has_entry, open_archive, read_entry};
use crate::io::write_safe;
use crate::options::InstallOptions;
use crate::support::parse_release_date;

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
    /// 1.13 及以后：Forge 用 ModLauncher，OptiFine 必须是带 `mods.toml` 的模组。
    Modlauncher,
}

/// 下载 OptiFine 得到的产物：生成 patch 只需要这里的版本号与 launchwrapper 来源。
#[derive(Debug, Clone)]
pub struct OptifineFiles {
    /// `optifine:OptiFine:<version>` 里的版本部分。
    pub library_version: String,
    /// 没有 Forge 时使用的 launchwrapper；有 Forge 时为 `None`（Forge 自己提供）。
    pub launchwrapper: Option<LaunchWrapper>,
}

/// 往安装图里追加 OptiFine：先下载 jar，再生成 patch。
///
/// 「下载 OptiFine」依赖版本列表、原版版本 JSON（判断 Forge 是否已进入 ModLauncher
/// 时代）与共享的 `libraries/`，仍可与版本 jar、资源、Forge 安装等步骤并行。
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
            move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
                let options = options.clone();
                let downloads = downloads.clone();
                let mc_version = mc_version.clone();
                let optifine_version = optifine_version.clone();
                let forge = if !has_forge {
                    ForgeMode::None
                } else if forge_uses_modlauncher(version.json.release_time.as_deref()) {
                    ForgeMode::Modlauncher
                } else {
                    ForgeMode::Launchwrapper
                };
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
        task_fn(
            move |files: Arc<OptifineFiles>, ctx: TaskContext| async move {
                let patch = install_optifine(&files, has_forge);
                ctx.log(format!("已生成 OptiFine {} patch", patch.version));
                Ok(patch)
            },
        ),
    )
}

/// 下载 OptiFine jar，并确定它需要的 launchwrapper。
///
/// 只依赖 OptiFine 的版本列表与共享的 `libraries/` 目录，不碰版本 JSON，因此可以和
/// 其它下载步骤并行。`forge` 决定是否沿用 Forge 提供的 launchwrapper，以及
/// ModLauncher 时代是否允许这个组合。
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
    let bundled = bundled_launchwrapper_version(&mut archive)?;

    ensure_forge_supported(
        &entry.version(),
        forge,
        has_entry(&mut archive, "META-INF/mods.toml"),
    )?;

    let launchwrapper = if forge != ForgeMode::None {
        ctx.log("Forge 已提供 launchwrapper，跳过 OptiFine 自带的版本");
        None
    } else if let Some(version) = bundled {
        let inner = format!("launchwrapper-of-{version}.jar");
        let bytes = read_entry(&mut archive, &inner)?;
        let target = libraries_dir(&options.root_path).join(lib_name_to_path(&format!(
            "{LAUNCHWRAPPER_LIBRARY}:of-{version}"
        )));
        write_safe(&target, &bytes).await?;
        ctx.log(format!("解出 {}", base_name(&target)));
        Some(LaunchWrapper::Bundled(version))
    } else {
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
    };

    Ok(OptifineFiles {
        library_version,
        launchwrapper,
    })
}

/// Forge 从 1.13 起改用 ModLauncher；1.13 正式版发布于 2018-07-18。
const FORGE_MODLAUNCHER_SINCE: Date = date!(2018 - 07 - 18);

/// 该版本的 Forge 是否使用 ModLauncher（1.13 及以后）。
///
/// 发布时间缺失或无法解析时按 `false` 处理：宁可放过旧式组合，也不误报。
fn forge_uses_modlauncher(release_time: Option<&str>) -> bool {
    release_time
        .and_then(parse_release_date)
        .is_some_and(|date| date >= FORGE_MODLAUNCHER_SINCE)
}

/// 1.13+ 的 Forge 使用 ModLauncher，OptiFine 必须带 `META-INF/mods.toml` 才能作为
/// Forge 模组加载；没有这个文件的组合（1.13.x、1.14.4 F2/F3）在安装时直接报错。
fn ensure_forge_supported(
    optifine_version: &str,
    forge: ForgeMode,
    has_mods_toml: bool,
) -> Result<()> {
    if forge == ForgeMode::Modlauncher && !has_mods_toml {
        anyhow::bail!("OptiFine {optifine_version} 不支持与 Forge 同时安装");
    }
    Ok(())
}

/// 生成 OptiFine 的 patch。
///
/// * 没有 Forge：加 OptiFine + launchwrapper，主类改成 launchwrapper 的 `Launch`；
/// * 同时有 Forge：Forge 已经提供 launchwrapper，只加 OptiFine 库，主类保持 Forge 的，
///   tweaker 用 `OptiFineForgeTweaker`。
///
/// 真正的合并与写盘由安装图最后的「完成」步骤统一处理。
pub fn install_optifine(files: &OptifineFiles, has_forge: bool) -> VersionJsonPatch {
    let mut libraries = vec![Library {
        name: format!("{OPTIFINE_LIBRARY}:{}", files.library_version),
        ..Default::default()
    }];
    let main_class = if has_forge {
        None
    } else {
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
        Some("net.minecraft.launchwrapper.Launch".to_string())
    };
    let tweaker = if has_forge {
        "optifine.OptiFineForgeTweaker"
    } else {
        "optifine.OptiFineTweaker"
    };

    VersionJsonPatch {
        name: "optifine".to_string(),
        version: files.library_version.clone(),
        libraries,
        tweakers: vec![tweaker.to_string()],
        main_class,
        kind: None,
        release_time: None,
        arguments: None,
        extra: JsonMap::new(),
    }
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
    fn forge_switches_to_modlauncher_at_1_13() {
        assert!(!forge_uses_modlauncher(Some("2018-07-17")));
        assert!(forge_uses_modlauncher(Some("2018-07-18")));
        assert!(forge_uses_modlauncher(Some("2024-06-13T08:00:00+00:00")));
        assert!(!forge_uses_modlauncher(None));
        assert!(!forge_uses_modlauncher(Some("不是时间")));
    }

    #[test]
    fn modern_forge_needs_an_optifine_jar_with_mods_toml() {
        assert!(ensure_forge_supported("1.16.5_HD_U_G8", ForgeMode::Modlauncher, false).is_err());
        assert!(ensure_forge_supported("1.16.5_HD_U_G8", ForgeMode::Modlauncher, true).is_ok());
        // 1.13 之前的 Forge 仍走 launchwrapper，不需要 mods.toml。
        assert!(ensure_forge_supported("1.12.2_HD_U_E3", ForgeMode::Launchwrapper, false).is_ok());
        // 没有 Forge 时不受影响。
        assert!(ensure_forge_supported("1.16.5_HD_U_G8", ForgeMode::None, false).is_ok());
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
        };

        let patch = install_optifine(&files, false);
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
        };

        let patch = install_optifine(&files, false);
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
    fn forge_optifine_keeps_the_forge_main_class_and_skips_launchwrapper() {
        let mut json: VersionJson = serde_json::from_str(
            r#"{
                "id": "1.19-forge",
                "mainClass": "cpw.mods.bootstraplauncher.BootstrapLauncher",
                "arguments": {"game": ["--username", "${auth_player_name}"]}
            }"#,
        )
        .unwrap();
        let files = OptifineFiles {
            library_version: "1.19_HD_U_H8".to_string(),
            launchwrapper: None,
        };

        let patch = install_optifine(&files, true);
        json.apply_patch(&patch).unwrap();

        assert_eq!(
            json.version.main_class.as_deref(),
            Some("cpw.mods.bootstraplauncher.BootstrapLauncher")
        );
        assert!(json
            .version
            .libraries
            .iter()
            .any(|library| library.name == "optifine:OptiFine:1.19_HD_U_H8"));
        assert!(!json
            .version
            .libraries
            .iter()
            .any(|library| library.name.starts_with("net.minecraft:launchwrapper")));

        let game = json
            .version
            .arguments
            .as_ref()
            .unwrap()
            .game
            .as_ref()
            .unwrap();
        assert!(matches!(
            &game[game.len() - 2],
            dmcl_mcmeta::vanilla::Argument::Plain(value) if value == "--tweakClass"
        ));
        assert!(matches!(
            &game[game.len() - 1],
            dmcl_mcmeta::vanilla::Argument::Plain(value) if value == "optifine.OptiFineForgeTweaker"
        ));
    }
}
