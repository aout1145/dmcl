//! `install` —— 安装原版，可顺带装模组加载器。

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};

use dmcl_install::{
    InstallSpec, LoaderAvailability, LoaderKind, default_builtin_patches, default_version_name,
    install_task, validate_version_name,
};
use dmcl_mcmeta::fabric::FabricLoaderEntry;
use dmcl_mcmeta::forge::{ForgePromotions, ForgeVersionEntry};
use dmcl_mcmeta::layout::version_dir;
use dmcl_mcmeta::neoforge::NeoForgeListEntry;
use dmcl_mcmeta::optifine::OptiFineVersionEntry;
use dmcl_mcmeta::source::McMetaSource;
use dmcl_mirror::Source;

use dmcl_config::Config;

use super::handle_event;
use crate::cancel::cancel_on_ctrl_c;
use crate::progress::ProgressPrinter;

/// `install` 命令的参数。
pub(crate) struct InstallArgs {
    /// Minecraft 版本号。
    pub version_id: String,
    /// 本地版本目录名；省略时自动取名。
    pub name: Option<String>,
    /// 版本目录已存在时先删除再安装。
    pub force: bool,
    /// 加载器：`None` 表示不装，`Some(None)` 表示用最新版，`Some(Some(_))` 表示指定版本。
    pub forge: Option<Option<String>>,
    pub neoforge: Option<Option<String>>,
    pub fabric: Option<Option<String>>,
    pub optifine: Option<Option<String>>,
}

impl InstallArgs {
    /// 请求了哪些加载器（固定顺序：forge → neoforge → fabric → optifine）。
    fn requested_loaders(&self) -> Vec<(LoaderKind, Option<&str>)> {
        let mut loaders = Vec::new();
        for (kind, requested) in [
            (LoaderKind::Forge, &self.forge),
            (LoaderKind::NeoForge, &self.neoforge),
            (LoaderKind::Fabric, &self.fabric),
            (LoaderKind::OptiFine, &self.optifine),
        ] {
            if let Some(version) = requested {
                loaders.push((kind, version.as_deref()));
            }
        }
        loaders
    }
}

/// 校验加载器组合：互斥的加载器不能一起装。
fn check_loaders(loaders: &[(LoaderKind, Option<&str>)]) -> Result<()> {
    for (index, (kind, _)) in loaders.iter().enumerate() {
        if let Some((other, _)) = loaders[index + 1..]
            .iter()
            .find(|(other, _)| kind.conflicts_with(*other))
        {
            anyhow::bail!(
                "{} 不能与 {} 同时安装",
                kind.display_name(),
                other.display_name()
            );
        }
    }
    Ok(())
}

/// 从版本清单取某个 Minecraft 版本的发布时间。
pub(crate) async fn release_date(source: &Source, version_id: &str) -> Result<String> {
    let manifest = source.fetch_version_manifest().await?;
    manifest
        .find(version_id)
        .and_then(|entry| entry.release_time.clone())
        .with_context(|| format!("版本列表里没有 Minecraft {version_id} 的发布时间"))
}

/// 加载器组合里只要有一个当前不能自动安装，就把原因说清楚再退出。
pub(crate) fn check_availability(
    loaders: &[(LoaderKind, String)],
    version_id: &str,
    release_date: &str,
) -> Result<()> {
    for (kind, _) in loaders {
        match kind.availability(release_date) {
            LoaderAvailability::Auto => {}
            LoaderAvailability::ManualOnly => anyhow::bail!(
                "Minecraft {version_id} 不支持自动安装 {}",
                kind.display_name()
            ),
            LoaderAvailability::Unsupported => anyhow::bail!(
                "{} 不支持 Minecraft {version_id}（发布时间 {release_date}）",
                kind.display_name()
            ),
        }
    }
    Ok(())
}

/// `dacite install <mc-version-id> [version-name] [--forge …]`。
pub(crate) async fn run(args: InstallArgs, config: &Config, root_path: &Path) -> Result<()> {
    let source = config.download_source();

    let requested = args.requested_loaders();
    check_loaders(&requested)?;

    // `dmcl-install` 现在强制要求具体版本：没给就现场查最新。
    let mut loaders: Vec<(LoaderKind, String)> = Vec::new();
    for (kind, version) in requested {
        let version = match version {
            Some(version) => version.to_string(),
            None => latest_loader(&source, kind, &args.version_id).await?,
        };
        loaders.push((kind, version));
    }
    let date = release_date(&source, &args.version_id).await?;
    if !loaders.is_empty() {
        check_availability(&loaders, &args.version_id, &date)?;
    }

    let version_name = match &args.name {
        Some(name) => name.clone(),
        None => {
            let with_versions: Vec<(LoaderKind, Option<&str>)> = loaders
                .iter()
                .map(|(kind, version)| (*kind, Some(version.as_str())))
                .collect();
            default_version_name(&args.version_id, &with_versions)
        }
    };

    for (kind, version) in &loaders {
        println!("使用 {} {version}", kind.display_name());
    }
    for patch in default_builtin_patches(&date) {
        println!("应用内置补丁 {} {}", patch.name, patch.version);
    }
    println!("安装为 {version_name}");

    // 先把选项准备好，配置有问题时不要提前删掉已有版本。
    let options = Arc::new(config.install_options(source, root_path)?);
    if args.force {
        remove_existing_version(root_path, &version_name).await?;
    }

    let mut spec =
        InstallSpec::new(args.version_id.clone(), version_name).with_default_builtin_patches(&date);
    for (kind, version) in &loaders {
        spec = spec.with_loader(*kind, version.clone());
    }

    let mut printer = ProgressPrinter::new();
    let graph = install_task(options, spec);
    cancel_on_ctrl_c(graph.cancel_handle(), printer.cancelled_flag());
    let result = graph
        .run(|event| handle_event(&mut printer, event))
        .await
        .map(|_| ());
    printer.finish();
    result
}

/// `--force`：删除已存在的版本目录；不存在时什么也不做。
///
/// 先校验名称，避免 `versions/../…` 之类的名字把删除动作带到根目录外面。
async fn remove_existing_version(root_path: &Path, version_name: &str) -> Result<()> {
    validate_version_name(version_name)?;
    let dir = version_dir(root_path, version_name);
    match tokio::fs::remove_dir_all(&dir).await {
        Ok(()) => {
            println!("已删除原有版本目录：{}", dir.display());
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("无法删除版本目录 {}", dir.display())),
    }
}

/// 现场查加载器最新版本（install 没给版本时用）。
async fn latest_loader(source: &Source, kind: LoaderKind, mc_version: &str) -> Result<String> {
    let version = match kind {
        LoaderKind::Fabric => latest_fabric(&source.fetch_fabric_loaders(mc_version).await?),
        LoaderKind::Forge => {
            let (entries, promotions) = tokio::join!(
                source.fetch_forge_versions(mc_version),
                source.fetch_forge_promotions(),
            );
            let entries = entries?;
            let promotions = promotions.ok();
            latest_forge(&entries, promotions.as_ref(), mc_version)
        }
        LoaderKind::NeoForge => latest_neoforge(&source.fetch_neoforge_versions(mc_version).await?),
        LoaderKind::OptiFine => latest_optifine(&source.fetch_optifine_versions(mc_version).await?),
    };
    version.with_context(|| {
        format!(
            "Minecraft {mc_version} 没有可用的 {} 版本",
            kind.display_name()
        )
    })
}

/// 列表按 build 从新到旧；「最新」优先官方 promotions 的 `recommended`，取不到时回退
/// `branch == "recommended"`，再没有才取第一条。
fn latest_forge(
    entries: &[ForgeVersionEntry],
    promotions: Option<&ForgePromotions>,
    mc_version: &str,
) -> Option<String> {
    let by_promotion = promotions
        .and_then(|promos| promos.recommended(mc_version))
        .and_then(|version| entries.iter().find(|entry| entry.version == version));
    by_promotion
        .or_else(|| {
            entries
                .iter()
                .find(|entry| entry.branch.as_deref() == Some("recommended"))
        })
        .or_else(|| entries.first())
        .map(ForgeVersionEntry::full_name)
}

/// 列表从新到旧；「最新」优先稳定版，只有预览版时才取第一条。
fn latest_fabric(entries: &[FabricLoaderEntry]) -> Option<String> {
    entries
        .iter()
        .find(|entry| entry.loader.is_stable())
        .or_else(|| entries.first())
        .map(|entry| entry.loader.version.clone())
}

/// 列表从新到旧；NeoForge 不区分稳定 / 预览，直接取第一条。
fn latest_neoforge(entries: &[NeoForgeListEntry]) -> Option<String> {
    entries.first().map(|entry| entry.version.clone())
}

/// 列表稳定版优先、版本从新到旧；「最新」取第一条稳定版，只有预览版时才取第一条。
fn latest_optifine(entries: &[OptiFineVersionEntry]) -> Option<String> {
    entries
        .iter()
        .find(|entry| !entry.is_preview())
        .or_else(|| entries.first())
        .map(OptiFineVersionEntry::version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::fabric::FabricLoader;

    fn forge_entry(version: &str, branch: Option<&str>, build: u64) -> ForgeVersionEntry {
        ForgeVersionEntry {
            mcversion: "1.20.1".to_string(),
            version: version.to_string(),
            branch: branch.map(str::to_string),
            build,
            ..Default::default()
        }
    }

    fn fabric_entry(version: &str, stable: bool) -> FabricLoaderEntry {
        FabricLoaderEntry {
            loader: FabricLoader {
                version: version.to_string(),
                stable: Some(stable),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn optifine_entry(kind: &str, patch: &str, filename: &str) -> OptiFineVersionEntry {
        OptiFineVersionEntry {
            kind: kind.to_string(),
            patch: patch.to_string(),
            filename: filename.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn requested_loaders_follow_a_fixed_order() {
        let args = InstallArgs {
            version_id: "1.20.1".into(),
            name: None,
            force: false,
            forge: Some(Some("47.2.0".into())),
            neoforge: None,
            fabric: Some(None),
            optifine: Some(Some("HD_U_H8".into())),
        };
        let loaders = args.requested_loaders();
        assert_eq!(loaders.len(), 3);
        assert_eq!(loaders[0].0, LoaderKind::Forge);
        assert_eq!(loaders[1].0, LoaderKind::Fabric);
        assert_eq!(loaders[2].0, LoaderKind::OptiFine);
    }

    #[tokio::test]
    async fn force_only_removes_a_valid_version_directory() {
        let root = crate::temp_dir("install-force");
        let _ = tokio::fs::remove_dir_all(&root).await;
        let dir = version_dir(&root, "1.20.1");
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join("old.txt"), b"old").await.unwrap();

        remove_existing_version(&root, "1.20.1").await.unwrap();
        assert!(!dir.exists());

        // 已经不存在时再删一次仍然成功
        remove_existing_version(&root, "1.20.1").await.unwrap();

        // 非法名称在碰磁盘前就被拒绝
        assert!(remove_existing_version(&root, "../逃逸").await.is_err());
        assert!(root.exists());

        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    #[test]
    fn latest_forge_prefers_the_recommended_build() {
        let entries = [
            forge_entry("47.3.0", None, 3),
            forge_entry("47.2.0", Some("recommended"), 2),
        ];
        assert_eq!(
            latest_forge(&entries, None, "1.20.1").as_deref(),
            Some("1.20.1-47.2.0-recommended")
        );
    }

    #[test]
    fn latest_forge_prefers_the_promotions_recommended_build() {
        let entries = [
            forge_entry("47.3.0", None, 3),
            forge_entry("47.2.0", None, 2),
            forge_entry("47.1.0", None, 1),
        ];
        let promotions: ForgePromotions =
            serde_json::from_str(r#"{"promos":{"1.20.1-recommended":"47.2.0"}}"#).unwrap();
        assert_eq!(
            latest_forge(&entries, Some(&promotions), "1.20.1").as_deref(),
            Some("1.20.1-47.2.0")
        );
    }

    #[test]
    fn latest_forge_falls_back_to_the_first_build() {
        let entries = [
            forge_entry("47.3.0", None, 3),
            forge_entry("47.2.0", None, 2),
        ];
        assert_eq!(
            latest_forge(&entries, None, "1.20.1").as_deref(),
            Some("1.20.1-47.3.0")
        );
    }

    #[test]
    fn latest_fabric_prefers_a_stable_loader() {
        let entries = [
            fabric_entry("0.16.0-beta", false),
            fabric_entry("0.15.11", true),
        ];
        assert_eq!(latest_fabric(&entries).as_deref(), Some("0.15.11"));
    }

    #[test]
    fn latest_fabric_falls_back_to_a_preview_loader() {
        let entries = [
            fabric_entry("0.16.0-beta.2", false),
            fabric_entry("0.16.0-beta.1", false),
        ];
        assert_eq!(latest_fabric(&entries).as_deref(), Some("0.16.0-beta.2"));
    }

    #[test]
    fn latest_neoforge_uses_the_first_entry() {
        let entries = [
            NeoForgeListEntry {
                version: "21.1.66".to_string(),
                ..Default::default()
            },
            NeoForgeListEntry {
                version: "21.1.65".to_string(),
                ..Default::default()
            },
        ];
        assert_eq!(latest_neoforge(&entries).as_deref(), Some("21.1.66"));
    }

    #[test]
    fn latest_optifine_prefers_a_stable_build_over_a_newer_preview() {
        // 取数按稳定版优先排序，更新的预览版会排在旧稳定版之前。
        let entries = [
            optifine_entry("HD_U_I1", "pre1", "preview_OptiFine_1.19_HD_U_I1_pre1.jar"),
            optifine_entry("HD_U", "H9", "OptiFine_1.19_HD_U_H9.jar"),
        ];
        assert_eq!(latest_optifine(&entries).as_deref(), Some("HD_U_H9"));
    }

    #[test]
    fn latest_optifine_falls_back_to_a_preview() {
        let entries = [
            optifine_entry("HD_U_H9", "pre2", "preview_OptiFine_1.19_HD_U_H9_pre2.jar"),
            optifine_entry("HD_U_H9", "pre1", "preview_OptiFine_1.19_HD_U_H9_pre1.jar"),
        ];
        assert_eq!(latest_optifine(&entries).as_deref(), Some("HD_U_H9_pre2"));
    }

    #[test]
    fn latest_helpers_return_none_for_empty_lists() {
        assert!(latest_forge(&[], None, "1.20.1").is_none());
        assert!(latest_fabric(&[]).is_none());
        assert!(latest_neoforge(&[]).is_none());
        assert!(latest_optifine(&[]).is_none());
    }

    #[test]
    fn conflicting_loaders_are_rejected() {
        let err =
            check_loaders(&[(LoaderKind::Fabric, None), (LoaderKind::NeoForge, None)]).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("Fabric"), "{message}");
        assert!(message.contains("NeoForge"), "{message}");
    }

    #[test]
    fn forge_may_stack_optifine() {
        assert!(check_loaders(&[(LoaderKind::Forge, None), (LoaderKind::OptiFine, None)]).is_ok());
    }
}
