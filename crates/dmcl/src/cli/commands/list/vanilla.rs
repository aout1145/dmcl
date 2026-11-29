//! `list vanilla` —— 列出原版 Minecraft 版本。

use anyhow::Result;

use crate::config::Config;

/// `dacite list vanilla`。
pub(crate) async fn run(config: &Config, kinds: &[String]) -> Result<()> {
    let source = config.download_source();
    let manifest = source.fetch_version_manifest().await?;
    // 从新到旧输出
    for version in manifest.filter_kinds(kinds).rev() {
        println!("{} {}", version.kind, version.id);
    }
    Ok(())
}
