//! `root list` —— 列出全部根目录，当前目录用 `*` 标出。

use anyhow::Result;
use dialoguer::console::Style;

use crate::config::Config;

/// `dacite root list`。
pub(crate) fn run(config: &Config) -> Result<()> {
    for (name, path) in config.roots() {
        let marker = if config.minecraft_root == name {
            '*'
        } else {
            ' '
        };
        println!(
            "{marker} {name} {}",
            Style::new().dim().apply_to(path.display().to_string())
        );
    }
    Ok(())
}
