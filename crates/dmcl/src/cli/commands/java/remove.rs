//! `java remove` —— 删除已配置的 Java。

use std::path::Path;

use anyhow::{Result, anyhow};

use crate::config::{Config, JavaChoice, normalize_java_input_path, same_java_path};

/// `dacite java remove <path>`。
pub(crate) async fn run(path: &Path, config: &mut Config) -> Result<()> {
    let normalized = normalize_java_input_path(path);
    let index = config
        .java
        .find_index(&normalized)
        .ok_or_else(|| anyhow!("Java 不存在：{}", path.display()))?;
    let stored = config.java.installations[index].path.clone();
    let launch_selected = matches!(
        &config.launch.java,
        JavaChoice::Selected(selected) if selected == &stored || same_java_path(selected, &stored)
    );
    let installer_selected = matches!(
        &config.java.installer,
        JavaChoice::Selected(selected) if selected == &stored || same_java_path(selected, &stored)
    );

    config.remove_java(&stored)?;
    config.save().await?;
    println!("已删除 Java：{}", stored.display());
    if launch_selected {
        println!("启动使用的 Java 改为：自动选择");
    }
    if installer_selected {
        println!("安装使用的 Java 改为：自动选择");
    }
    Ok(())
}
