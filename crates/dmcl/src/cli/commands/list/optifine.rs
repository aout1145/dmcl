//! `list optifine` —— 列出 OptiFine 版本。

use anyhow::Result;

use crate::cli::commands::print_item;
use crate::config::Config;
use dmcl_mcmeta::source::McMetaSource;

/// `dacite list optifine`。
pub(crate) async fn run(config: &Config, verid: &str) -> Result<()> {
    let source = config.download_source();
    // fetch 按稳定 / 预览与版本号从新到旧排序，反过来让新版本落在底部
    for entry in source
        .fetch_optifine_versions(verid)
        .await?
        .into_iter()
        .rev()
    {
        let label = if entry.is_preview() {
            "预览版"
        } else {
            "稳定版"
        };
        print_item(false, &entry.version(), label);
    }
    Ok(())
}
