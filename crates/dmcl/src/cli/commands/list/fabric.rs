//! `list fabric` —— 列出 Fabric 版本。

use anyhow::Result;

use crate::config::Config;

/// `dacite list fabric`。
pub(crate) async fn run(config: &Config, verid: &str) -> Result<()> {
    let source = config.download_source();
    // fetch 已按 loader 版本从新到旧排序
    for entry in source.fetch_fabric_loaders(verid).await? {
        println!(
            "{verid}/{}{}",
            entry.loader.version,
            if entry.loader.is_stable() {
                "(recommanded)"
            } else {
                ""
            }
        );
    }
    Ok(())
}
