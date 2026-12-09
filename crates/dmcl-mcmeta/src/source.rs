//! 下载源：MC 的下载根、镜像覆盖关系，以及 MC 的取数入口。
//!
//! 镜像策略、base 分组、重试与限流都在 `dmcl-mirror`；这个模块只描述 Minecraft 的
//! 领域数据：有哪些根、每个镜像覆盖哪些根，并把它们组装成一份 [`MirrorSet`]。
//!
//! 文档里的 url 是真实地址；[`mirror_set`] 提供 MC 的官方 / 镜像 base 分组，
//! 下载时展开候选，写盘前再还原官方地址。下载源在构造时建立一次根表。

use anyhow::Result;
use dmcl_mirror::{FetchOptions, MirrorPolicy, MirrorSet, Source, UrlGroup};

use crate::fabric::FabricLoaderEntry;
use crate::forge::ForgeVersionEntry;
use crate::neoforge::NeoForgeListEntry;
use crate::optifine::OptiFineVersionEntry;
use crate::vanilla::jre::{JreManifest, JreRuntimeManifest};
use crate::vanilla::manifest::VersionManifest;
use crate::vanilla::version::VersionJson;

/// 一个镜像。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mirror {
    Official,
    Bmclapi,
    ForgeCdn,
}

impl Mirror {
    /// 全部镜像（官方在前，其余按优先级）。
    const ALL: [Mirror; 3] = [Mirror::Official, Mirror::Bmclapi, Mirror::ForgeCdn];
}

// ---------------------------------------------------------------------------
// 下载根
// ---------------------------------------------------------------------------

/// 一个下载根。每个根在各镜像下对应一个（或几个等价的）base url。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Root {
    /// Mojang 的版本元数据（`piston-meta`）。
    McMeta,
    /// Mojang 的版本文件（`piston-data`，新版客户端 jar 在这里）。
    McData,
    /// 旧的 `launcher.mojang.com` 资源。
    McLauncher,
    /// 官方库仓库（libraries）。
    McMaven,
    /// 资源文件（assets objects）。
    McAssets,
    /// Forge 的 maven 仓库。
    ForgeMaven,
    /// NeoForge 的 maven 仓库。
    NeoForgeMaven,
    /// Fabric 的元数据接口。
    FabricMeta,
    /// Fabric 的 maven 仓库。
    FabricMaven,
}

impl Root {
    /// 全部下载根。
    pub const ALL: [Root; 9] = [
        Root::McMeta,
        Root::McData,
        Root::McLauncher,
        Root::McMaven,
        Root::McAssets,
        Root::ForgeMaven,
        Root::NeoForgeMaven,
        Root::FabricMeta,
        Root::FabricMaven,
    ];

    /// 官方镜像下的 base url。
    ///
    /// 返回切片是因为同一个仓库可能有多个等价域名（Forge 的
    /// `files.minecraftforge.net/maven` 与 `maven.minecraftforge.net` 就是同一个仓库）。
    pub fn official_bases(self) -> &'static [&'static str] {
        match self {
            Root::McMeta => &["https://piston-meta.mojang.com"],
            Root::McData => &["https://piston-data.mojang.com"],
            Root::McLauncher => &["https://launcher.mojang.com"],
            Root::McMaven => &["https://libraries.minecraft.net"],
            Root::McAssets => &["https://resources.download.minecraft.net"],
            Root::ForgeMaven => &[
                "https://files.minecraftforge.net/maven",
                "https://maven.minecraftforge.net",
            ],
            Root::NeoForgeMaven => &["https://maven.neoforged.net/releases"],
            Root::FabricMeta => &["https://meta.fabricmc.net"],
            Root::FabricMaven => &["https://maven.fabricmc.net"],
        }
    }

    /// 官方规范 base（第一个等价域名）。
    pub fn official_base(self) -> &'static str {
        self.official_bases()[0]
    }

    /// `mirror` 真正镜像的该根的 base url；`None` 表示该镜像不镜像这个根。
    pub fn mirror_bases(self, mirror: Mirror) -> Option<&'static [&'static str]> {
        match mirror {
            Mirror::Official => Some(self.official_bases()),
            Mirror::Bmclapi => match self {
                Root::McMeta => Some(&["https://bmclapi2.bangbang93.com"]),
                Root::McMaven => Some(&["https://bmclapi2.bangbang93.com/maven"]),
                Root::McAssets => Some(&["https://bmclapi2.bangbang93.com/assets"]),
                Root::ForgeMaven => Some(&["https://bmclapi2.bangbang93.com/maven"]),
                Root::NeoForgeMaven => Some(&["https://bmclapi2.bangbang93.com/maven"]),
                Root::FabricMeta => Some(&["https://bmclapi2.bangbang93.com/fabric-meta"]),
                Root::FabricMaven => Some(&["https://bmclapi2.bangbang93.com/maven"]),
                // bmclapi 不镜像这两个根（不改写）
                Root::McData | Root::McLauncher => None,
            },
            // ForgeCDN 只镜像 NeoForge 的 maven 仓库，其他根一律不覆盖。
            Mirror::ForgeCdn => match self {
                Root::NeoForgeMaven => Some(&["https://neoforged.forgecdn.net/releases"]),
                _ => None,
            },
        }
    }

    /// `mirror` 下该根的规范 base url。
    ///
    /// 只为「这个接口只有某个镜像提供」的场景使用（例如 Forge / OptiFine 的版本列表）。
    pub fn base(self, mirror: Mirror) -> &'static str {
        match self.mirror_bases(mirror) {
            Some(bases) => bases[0],
            None => self.official_base(),
        }
    }
}

fn url_group(root: Root) -> UrlGroup {
    UrlGroup::new(
        root.official_bases().iter().map(|base| (*base).to_string()),
        Mirror::ALL
            .into_iter()
            .filter(|mirror| *mirror != Mirror::Official)
            .filter_map(|mirror| {
                root.mirror_bases(mirror)
                    .and_then(|bases| bases.first())
                    .map(|base| (*base).to_string())
            }),
    )
}

/// Minecraft 的官方源与全部镜像。
pub fn mirror_set() -> MirrorSet {
    MirrorSet::new(Root::ALL.into_iter().map(url_group).collect())
}

// ---------------------------------------------------------------------------
// 下载源与 MC 取数
// ---------------------------------------------------------------------------

/// 按策略构造使用 MC 根表的下载源。
pub fn download_source(policy: MirrorPolicy) -> Source {
    Source::new(FetchOptions::default(), mirror_set(), policy)
}

/// 只用官方源。
pub fn official_source() -> Source {
    download_source(MirrorPolicy::OfficialOnly)
}

/// Minecraft 的取数入口：由 `dmcl_mirror::Source` 实现，调用方 `use` 这个 trait 后
/// 仍可写 `source.fetch_version_manifest()`。
#[async_trait::async_trait]
pub trait McMetaSource {
    async fn fetch_version_manifest(&self) -> Result<VersionManifest>;
    async fn fetch_version_json_by_id(&self, version_id: &str) -> Result<VersionJson>;
    async fn fetch_fabric_loaders(&self, mc_version: &str) -> Result<Vec<FabricLoaderEntry>>;
    async fn fetch_fabric_profile(
        &self,
        mc_version: &str,
        loader_version: &str,
    ) -> Result<VersionJson>;
    async fn fetch_forge_versions(&self, mc_version: &str) -> Result<Vec<ForgeVersionEntry>>;
    async fn fetch_neoforge_versions(&self, mc_version: &str) -> Result<Vec<NeoForgeListEntry>>;
    async fn fetch_optifine_versions(&self, mc_version: &str) -> Result<Vec<OptiFineVersionEntry>>;
    async fn fetch_jre_manifest(&self) -> Result<JreManifest>;
    async fn fetch_jre_runtime_manifest(&self, url: &str) -> Result<JreRuntimeManifest>;
}

#[async_trait::async_trait]
impl McMetaSource for Source {
    async fn fetch_version_manifest(&self) -> Result<VersionManifest> {
        crate::vanilla::urls::fetch_version_manifest(self).await
    }

    async fn fetch_version_json_by_id(&self, version_id: &str) -> Result<VersionJson> {
        crate::vanilla::urls::fetch_version_json_by_id(self, version_id).await
    }

    async fn fetch_fabric_loaders(&self, mc_version: &str) -> Result<Vec<FabricLoaderEntry>> {
        crate::fabric::fetch_fabric_loaders(self, mc_version).await
    }

    async fn fetch_fabric_profile(
        &self,
        mc_version: &str,
        loader_version: &str,
    ) -> Result<VersionJson> {
        crate::fabric::fetch_fabric_profile(self, mc_version, loader_version).await
    }

    async fn fetch_forge_versions(&self, mc_version: &str) -> Result<Vec<ForgeVersionEntry>> {
        crate::forge::fetch_forge_versions(self, mc_version).await
    }

    async fn fetch_neoforge_versions(&self, mc_version: &str) -> Result<Vec<NeoForgeListEntry>> {
        crate::neoforge::fetch_neoforge_versions(self, mc_version).await
    }

    async fn fetch_optifine_versions(&self, mc_version: &str) -> Result<Vec<OptiFineVersionEntry>> {
        crate::optifine::fetch_optifine_versions(self, mc_version).await
    }

    async fn fetch_jre_manifest(&self) -> Result<JreManifest> {
        let mut manifest: JreManifest = self
            .fetch_json(crate::vanilla::jre::JRE_MANIFEST_URL)
            .await?;
        self.mirror_set().resolve_official_urls(&mut manifest);
        Ok(manifest)
    }

    async fn fetch_jre_runtime_manifest(&self, url: &str) -> Result<JreRuntimeManifest> {
        let mut manifest: JreRuntimeManifest = self.fetch_json(url).await?;
        self.mirror_set().resolve_official_urls(&mut manifest);
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mc_bases_are_recognised() {
        let source = official_source();
        let set = source.mirror_set();

        assert_eq!(
            set.official_url("https://libraries.minecraft.net/a/b.jar"),
            "https://libraries.minecraft.net/a/b.jar"
        );
        assert_eq!(
            set.official_url("https://bmclapi2.bangbang93.com/maven/a/b.jar"),
            "https://libraries.minecraft.net/a/b.jar"
        );
        assert_eq!(
            set.official_url("https://neoforged.forgecdn.net/releases/net/neoforged/a.jar"),
            "https://maven.neoforged.net/releases/net/neoforged/a.jar"
        );
    }

    #[test]
    fn mirror_first_expands_known_roots_in_priority_order() {
        let source = download_source(MirrorPolicy::MirrorFirst);

        assert_eq!(
            source.candidates("https://libraries.minecraft.net/a.jar"),
            vec![
                "https://bmclapi2.bangbang93.com/maven/a.jar".to_string(),
                "https://libraries.minecraft.net/a.jar".to_string(),
            ]
        );
        // ForgeCDN 只覆盖 NeoForge 的 maven，排在 bmclapi 之后。
        assert_eq!(
            source.candidates("https://maven.neoforged.net/releases/a.jar"),
            vec![
                "https://bmclapi2.bangbang93.com/maven/a.jar".to_string(),
                "https://neoforged.forgecdn.net/releases/a.jar".to_string(),
                "https://maven.neoforged.net/releases/a.jar".to_string(),
            ]
        );
        // 两个镜像都不覆盖的根回落到官方。
        assert_eq!(
            source.candidates("https://piston-data.mojang.com/x"),
            vec!["https://piston-data.mojang.com/x".to_string()]
        );
    }

    #[test]
    fn official_only_never_uses_a_mirror() {
        let source = official_source();
        assert_eq!(
            source.candidates("https://libraries.minecraft.net/a.jar"),
            vec!["https://libraries.minecraft.net/a.jar".to_string()]
        );
    }
}
