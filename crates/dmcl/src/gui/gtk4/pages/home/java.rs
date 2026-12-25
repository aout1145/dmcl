//! 主页启动时的 Java 选择与自动安装写回。
//!
//! GUI 与 CLI 的策略不同：先用配置里仍然存在的 Java；一个都没有时扫描本机，把结果合并
//! 进 `java.installations` 后继续启动。自动下载 JRE 成功后由 [`GuiJavaInstalledHook`] 写回配置。

use anyhow::{Result, anyhow};
use dmcl_java::{JavaDetails, JavaInstalledHook, JavaOption, JavaResolver};

use crate::config::{
    JavaChoice, JavaInstallation, configured_java, merge_javas, normalize_java_path,
    resolve_from_config, scan_configs,
};
use crate::gui::gtk4::app::{ConfigRef, config_store};

/// 按 GUI 策略选择 Java：读当前配置，必要时扫描本机并写回。
pub(crate) struct GuiJavaResolver {
    pub(crate) choice: JavaChoice,
    pub(crate) config: ConfigRef,
}

#[async_trait::async_trait]
impl JavaResolver for GuiJavaResolver {
    async fn resolve(&self, required_major: u32) -> Result<JavaOption> {
        let installations = self.config.read().java.installations.clone();
        if !self.choice.is_auto() {
            return resolve_from_config(required_major, &self.choice, &installations, false).await;
        }

        if let Some(java) = configured_java(required_major, &installations) {
            return Ok(java);
        }

        let found = scan_configs().await;
        if found.is_empty() {
            return Err(anyhow!(
                "未找到可用的 Java，请先安装 Java 或在配置中添加 Java 路径"
            ));
        }
        let selected = configured_java(required_major, &found);

        // 扫描结果写回配置，供下次启动直接使用；保存失败不打断本次启动。
        let _ = config_store::store()
            .update_async(move |config| {
                merge_javas(&mut config.java.installations, &found);
            })
            .await;
        selected.ok_or_else(|| anyhow!("未找到合适的 Java，请先安装 Java"))
    }
}

/// 自动下载 JRE 并探测成功后，把新 Java 写回 `java.installations`。
///
/// 写回失败只影响下次启动，不阻断本次启动。
pub(crate) struct GuiJavaInstalledHook;

#[async_trait::async_trait]
impl JavaInstalledHook for GuiJavaInstalledHook {
    async fn on_installed(&self, details: &JavaDetails) -> Result<()> {
        let found = vec![JavaInstallation {
            path: normalize_java_path(&dmcl_java::java_dir(&details.option.path)),
            major: details.option.major,
            arch: details.option.arch,
        }];
        let _ = config_store::store()
            .update_async(move |config| {
                merge_javas(&mut config.java.installations, &found);
            })
            .await;
        Ok(())
    }
}
