//! `root remove` —— 删除具名 Minecraft 根目录。

use anyhow::Result;

use crate::config::Config;

/// `dacite root remove <name>`。
pub(crate) async fn run(name: &str, config: &mut Config) -> Result<()> {
    let was_default = config
        .minecraft
        .default_root_name()
        .is_ok_and(|default| default == name);
    config.minecraft.remove_root(name)?;
    let default = config
        .minecraft
        .default_root_name()
        .unwrap_or_default()
        .to_string();
    config.save().await?;
    println!("已删除目录：{name}");
    if was_default {
        println!("当前目录改为：{default}");
    }
    Ok(())
}
