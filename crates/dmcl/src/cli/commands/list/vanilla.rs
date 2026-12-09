//! `list vanilla` —— 列出原版 Minecraft 版本。

use anyhow::Result;

use crate::cli::commands::print_item;
use crate::config::Config;
use dmcl_mcmeta::source::McMetaSource;

/// `dacite list vanilla`。
pub(crate) async fn run(config: &Config, kinds: &[String]) -> Result<()> {
    let source = config.download_source();
    let manifest = source.fetch_version_manifest().await?;
    // manifest 从新到旧，反过来输出，新版本落在终端底部
    for version in manifest.filter_kinds(kinds).rev() {
        print_item(false, &version.id, kind_label(&version.kind));
    }
    Ok(())
}

/// 版本类型的中文说明；不认识的类型保持原文。
fn kind_label(kind: &str) -> &str {
    match kind {
        "release" => "正式版",
        "snapshot" => "快照",
        "old_beta" | "old_alpha" | "alpha" | "beta" => "远古版",
        other => other,
    }
}
