//! `list optifine` —— 列出 OptiFine 版本。

use anyhow::Result;

use crate::config::Config;

/// `dacite list optifine`。
pub(crate) async fn run(config: &Config, verid: &str) -> Result<()> {
    let source = config.download_source();
    // fetch 已按稳定版 / 预览版与版本号从新到旧排序
    for entry in source.fetch_optifine_versions(verid).await? {
        println!(
            "{}{}",
            entry.version(),
            if entry.is_preview() {
                " (预览版)"
            } else {
                ""
            }
        );
    }
    Ok(())
}
