//! `java remove` —— 删除已配置的 Java。

use anyhow::Result;

use crate::config::{Config, JavaChoice};

/// `dacite java remove <name>`。
pub(crate) async fn run(name: &str, config: &mut Config) -> Result<()> {
    let launch_selected =
        matches!(&config.launch.java, JavaChoice::Named(selected) if selected == name);
    let download_selected =
        matches!(&config.download.java, JavaChoice::Named(selected) if selected == name);

    config.remove_java(name)?;
    config.save().await?;
    println!("已删除 Java：{name}");
    if launch_selected {
        println!("启动使用的 Java 改为：自动选择");
    }
    if download_selected {
        println!("安装使用的 Java 改为：自动选择");
    }
    Ok(())
}
