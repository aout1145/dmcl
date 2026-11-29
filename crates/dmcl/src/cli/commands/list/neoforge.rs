//! `list neoforge` —— 列出 NeoForge 版本。

use anyhow::Result;

use crate::config::Config;

/// `dacite list neoforge`。
pub(crate) async fn run(config: &Config, verid: &str) -> Result<()> {
    let source = config.download_source();
    // fetch 已按版本号从新到旧排序
    for entry in source.fetch_neoforge_versions(verid).await? {
        println!("{}", entry.version);
    }
    Ok(())
}
