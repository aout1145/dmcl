//! `list neoforge` —— 列出 NeoForge 版本。

use anyhow::Result;

use crate::cli::commands::print_item;
use crate::config::Config;
use dmcl_mcmeta::source::McMetaSource;

/// `dacite list neoforge`。
pub(crate) async fn run(config: &Config, verid: &str) -> Result<()> {
    let source = config.download_source();
    // fetch 按版本号从新到旧排序，反过来让新版本落在底部
    for entry in source
        .fetch_neoforge_versions(verid)
        .await?
        .into_iter()
        .rev()
    {
        print_item(false, &entry.version, "");
    }
    Ok(())
}
