//! `root list` —— 列出全部根目录，当前目录用 `*` 标出。

use anyhow::Result;

use crate::cli::commands::print_item;
use crate::config::Config;

/// `dacite root list`。
pub(crate) fn run(config: &Config) -> Result<()> {
    for (name, path) in config.minecraft.roots() {
        let current = config
            .minecraft
            .default_root_name()
            .is_ok_and(|default| default == name);
        print_item(current, &name, &path.display().to_string());
    }
    Ok(())
}
