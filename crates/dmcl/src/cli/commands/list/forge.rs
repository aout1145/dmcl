//! `list forge` —— 列出 Forge 版本。

use anyhow::Result;

use crate::cli::commands::print_item;
use crate::config::Config;
use dmcl_mcmeta::source::McMetaSource;

/// `dacite list forge`。
pub(crate) async fn run(config: &Config, verid: &str) -> Result<()> {
    let source = config.download_source();
    // fetch 按 build 从新到旧排序，反过来让新版本落在底部
    for version in source.fetch_forge_versions(verid).await?.into_iter().rev() {
        print_item(false, &version.full_name(), "");
    }
    Ok(())
}
