//! 启动后运行的后台任务。
//!
//! 目前只有内置补丁的静默处理：扫描所有根目录下的实例，历史里启用的内置补丁版本落后时
//! 重装，不再适用于当前版本时移除，直接重建对应版本 JSON 与安装历史。处理只保留原有补丁
//! 顺序，不新增未启用的内置补丁；失败、需要联网或 Java 时完全静默，下次启动或用户手动
//! 应用时再试。

use std::sync::Arc;

use dmcl_install::upgrade_builtin_patches_task;
use dmcl_mcmeta::layout::installed_versions;

use super::ConfigRef;

/// 在后台扫描所有 root 并静默处理内置补丁。
pub(crate) fn spawn(config: ConfigRef) {
    let roots: Vec<_> = config
        .read()
        .roots()
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    if roots.is_empty() {
        return;
    }
    relm4::spawn(async move {
        for root in roots {
            let options = {
                let config = config.read();
                config.install_options(config.download_source(), &root)
            };
            let Ok(options) = options else {
                continue;
            };
            let options = Arc::new(options);
            let Ok(versions) = installed_versions(&root).await else {
                continue;
            };
            for version in versions {
                let Ok(Some(graph)) =
                    upgrade_builtin_patches_task(Arc::clone(&options), version.name).await
                else {
                    continue;
                };
                let _ = graph.run(|_| {}).await;
            }
        }
    });
}
