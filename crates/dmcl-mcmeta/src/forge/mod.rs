//! Forge 的元数据、地址与取数（版本列表、安装器地址、安装器档案）。

use std::collections::HashMap;

use anyhow::Result;
use serde::Deserialize;

use crate::source::{Mirror, Root};
use dmcl_mirror::Source;

pub mod install_profile;
pub use install_profile::{DataEntry, DataPair, InstallEntry, InstallProfile, Processor, Side};

/// `bmclapi .../forge/minecraft/<mcver>` 的一项。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ForgeVersionEntry {
    #[serde(default)]
    pub mcversion: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub branch: Option<String>,
    /// build 号 —— 不可能为负。
    #[serde(default)]
    pub build: u64,
    /// 该 build 下各类文件的下载信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ForgeFile>>,
    /// 最后修改时间（ISO 8601）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    /// 未建模：bmclapi 的 Mongo 记账字段（`_id` / `__v`）。
    #[serde(flatten)]
    pub extra: crate::json::JsonMap,
}

/// Forge build 下的一个文件（changelog / installer / mdk / universal）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ForgeFile {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    /// 文件的 sha1。
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(flatten)]
    pub extra: crate::json::JsonMap,
}

impl ForgeVersionEntry {
    /// `<mcversion>-<version>[-<branch>]`。
    pub fn full_name(&self) -> String {
        let mut name = format!("{}-{}", self.mcversion, self.version);
        if let Some(branch) = self.branch.as_deref() {
            // `("branch" in ver.object && !ver["branch"].isNull())`
            name.push('-');
            name.push_str(branch);
        }
        name
    }
}

/// Forge 官方 `promotions_slim.json`（latest / recommended 通道）。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ForgePromotions {
    #[serde(default)]
    promos: HashMap<String, String>,
}

impl ForgePromotions {
    /// 某 Minecraft 版本的 `latest` 通道版本号（`version` 字段，不含 mcversion）。
    pub fn latest(&self, mc_version: &str) -> Option<&str> {
        self.promos
            .get(&format!("{mc_version}-latest"))
            .map(String::as_str)
    }

    /// 某 Minecraft 版本的 `recommended` 通道版本号。
    pub fn recommended(&self, mc_version: &str) -> Option<&str> {
        self.promos
            .get(&format!("{mc_version}-recommended"))
            .map(String::as_str)
    }
}

/// Forge 官方 promotions 地址。
///
/// **不可镜像**：没有镜像提供这份数据，`fetch_json` 展开候选时会原样返回。
const FORGE_PROMOTIONS_URL: &str =
    "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json";

/// 取 Forge 官方 promotions（latest / recommended 通道）。
pub(crate) async fn fetch_forge_promotions(source: &Source) -> Result<ForgePromotions> {
    source.fetch_json(FORGE_PROMOTIONS_URL).await
}

/// Forge 安装器：`https://files.minecraftforge.net/maven/net/minecraftforge/forge/<ver>/forge-<ver>-installer.jar`。
pub fn forge_installer_url(forge_version: &str) -> String {
    format!(
        "{}/net/minecraftforge/forge/{forge_version}/forge-{forge_version}-installer.jar",
        Root::ForgeMaven.official_base()
    )
}

/// Forge 版本列表地址。
///
/// **不可镜像**：这个 JSON 接口只有 bmclapi 提供，所以直接给出它的地址、不走镜像
/// （不在任何官方 base 下，`fetch_json` 展开候选时会原样返回，只在 bmclapi 上重试）。
fn forge_version_list_url(mc_version: &str) -> String {
    format!(
        "{}/forge/minecraft/{mc_version}",
        Root::McMeta.base(Mirror::Bmclapi)
    )
}

/// 取 Forge 版本列表（只有 bmclapi 提供），按 build 号从新到旧排序。
pub(crate) async fn fetch_forge_versions(
    source: &Source,
    mc_version: &str,
) -> Result<Vec<ForgeVersionEntry>> {
    let mut listing: Vec<ForgeVersionEntry> = source
        .fetch_json(&forge_version_list_url(mc_version))
        .await?;
    listing.sort_by_key(|entry| std::cmp::Reverse(entry.build));
    Ok(listing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_version_names_include_the_branch_when_present() {
        let entry: ForgeVersionEntry =
            serde_json::from_str(r#"{"mcversion":"1.7.10","version":"10.13.4.1614","build":1614}"#)
                .unwrap();
        assert_eq!(entry.full_name(), "1.7.10-10.13.4.1614");

        let entry: ForgeVersionEntry = serde_json::from_str(
            r#"{"mcversion":"1.20.1","version":"47.2.0","branch":"recommended","build":1637}"#,
        )
        .unwrap();
        assert_eq!(entry.full_name(), "1.20.1-47.2.0-recommended");

        // `"branch": null` 时不该多出一个横杠
        let entry: ForgeVersionEntry =
            serde_json::from_str(r#"{"mcversion":"1.20.1","version":"47.2.0","branch":null}"#)
                .unwrap();
        assert_eq!(entry.full_name(), "1.20.1-47.2.0");
    }

    #[test]
    fn forge_installer_url_uses_the_official_maven() {
        assert_eq!(
            forge_installer_url("1.20.1-47.2.0"),
            "https://files.minecraftforge.net/maven/net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0-installer.jar"
        );
    }

    #[test]
    fn forge_list_entries_keep_files_and_modified() {
        let entry: ForgeVersionEntry = serde_json::from_str(
            r#"{"mcversion":"1.21.1","version":"52.1.16","build":52010016,
                "modified":"2026-07-21T11:11:51.000Z",
                "files":[{"format":"jar","category":"installer","hash":"abc"}],
                "_id":"x","__v":0}"#,
        )
        .unwrap();
        assert_eq!(
            entry.files.as_ref().unwrap()[0].category.as_deref(),
            Some("installer")
        );
        assert_eq!(entry.modified.as_deref(), Some("2026-07-21T11:11:51.000Z"));
        // 未建模的 Mongo 记账字段落在 extra
        assert!(entry.extra.contains_key("_id"));
    }

    #[test]
    fn the_forge_version_list_url_is_bmclapi_only() {
        let url = forge_version_list_url("1.20.1");
        assert_eq!(
            url,
            "https://bmclapi2.bangbang93.com/forge/minecraft/1.20.1"
        );
        // 不在官方 base 下 ⇒ 不可镜像：候选列表里只有它自己，不会指向 piston-meta
        assert_eq!(crate::source::official_source().candidates(&url), vec![url]);
    }

    #[test]
    fn forge_promotions_parse_latest_and_recommended_channels() {
        let promotions: ForgePromotions = serde_json::from_str(
            r#"{"homepage":"https://files.minecraftforge.net/","promos":{
                "1.12.2-latest":"14.23.5.2864",
                "1.12.2-recommended":"14.23.5.2859",
                "1.20.1-latest":"47.4.32",
                "1.20.1-recommended":"47.4.32"
            }}"#,
        )
        .unwrap();

        assert_eq!(promotions.latest("1.12.2"), Some("14.23.5.2864"));
        assert_eq!(promotions.recommended("1.12.2"), Some("14.23.5.2859"));
        assert_eq!(promotions.latest("1.20.1"), Some("47.4.32"));
        assert_eq!(promotions.recommended("1.20.1"), Some("47.4.32"));
        assert_eq!(promotions.latest("1.21.1"), None);
        assert_eq!(promotions.recommended("1.21.1"), None);
    }

    #[test]
    fn the_forge_promotions_url_is_official_only() {
        let url = FORGE_PROMOTIONS_URL;
        assert_eq!(crate::source::official_source().candidates(url), vec![url]);
        assert_eq!(
            crate::source::download_source(dmcl_mirror::MirrorPolicy::MirrorFirst).candidates(url),
            vec![url]
        );
    }
}
