//! `root remove` —— 删除具名 Minecraft 根目录。

use anyhow::Result;

use crate::config::Config;

/// `dacite root remove <name>`。
pub(crate) async fn run(name: &str, config: &mut Config) -> Result<()> {
    let was_default = config.minecraft_root == name;
    config.remove_minecraft_root(name)?;
    config.save().await?;
    println!("已删除目录：{name}");
    if was_default {
        println!("当前目录改为：{}", config.minecraft_root);
    }
    Ok(())
}
