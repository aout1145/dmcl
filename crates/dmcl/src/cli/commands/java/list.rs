//! `java list` —— 列出已配置的 Java，启动使用的条目用 `*` 标出。

use anyhow::Result;
use dialoguer::console::Style;

use super::summary;
use crate::config::{Config, JavaChoice};

/// `dacite java list`。
pub(crate) fn run(config: &Config) -> Result<()> {
    if config.javas.is_empty() {
        println!("还没有配置任何 Java，用 dacite java search 或 dacite java add 添加。");
        return Ok(());
    }

    for (name, java) in &config.javas {
        let marker = match &config.launch.java {
            JavaChoice::Named(selected) if selected == name => '*',
            _ => ' ',
        };
        println!(
            "{marker} {name} {}",
            Style::new().dim().apply_to(summary(java))
        );
    }

    if let JavaChoice::Named(name) = &config.download.java {
        println!("安装使用的 Java：{name}");
    }
    Ok(())
}
