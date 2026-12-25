//! `java list` —— 列出已配置的 Java，启动使用的条目用 `*` 标出。

use anyhow::Result;

use super::summary;
use crate::cli::commands::print_item;
use crate::config::{Config, JavaChoice};

/// `dacite java list`。
pub(crate) fn run(config: &Config) -> Result<()> {
    if config.java.installations.is_empty() {
        println!("还没有配置任何 Java，用 dacite java search 或 dacite java add 添加。");
        return Ok(());
    }

    for java in &config.java.installations {
        let selected = matches!(
            &config.launch.java,
            JavaChoice::Selected(selected) if selected == &java.path
        );
        print_item(selected, &java.path.display().to_string(), &summary(java));
    }

    if let JavaChoice::Selected(path) = &config.java.installer {
        println!("安装使用的 Java：{}", path.display());
    }
    Ok(())
}
