//! `list forge` —— 列出 Forge 版本。

use anyhow::Result;

use crate::config::Config;

/// `dacite list forge`。
pub(crate) async fn run(config: &Config, verid: &str) -> Result<()> {
    let source = config.download_source();
    // fetch 已按 build 从新到旧排序
    for version in source.fetch_forge_versions(verid).await? {
        println!("{}", version.full_name());
    }
    Ok(())
}
