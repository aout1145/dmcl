//! `list fabric` —— 列出 Fabric 版本。

use anyhow::Result;

use crate::cli::commands::print_item;
use crate::config::Config;
use dmcl_mcmeta::source::McMetaSource;

/// `dacite list fabric`。
pub(crate) async fn run(config: &Config, verid: &str) -> Result<()> {
    let source = config.download_source();
    // fetch 按 loader 版本从新到旧排序，反过来让新版本落在底部
    for entry in source.fetch_fabric_loaders(verid).await?.into_iter().rev() {
        let label = if entry.loader.is_stable() {
            "稳定版"
        } else {
            "预览版"
        };
        print_item(false, &entry.loader.version, label);
    }
    Ok(())
}
