//! `root set` —— 把某个具名根目录设为当前目录。

use anyhow::Result;

use crate::config::Config;

/// `dacite root set <name>`。
pub(crate) async fn run(name: &str, config: &mut Config) -> Result<()> {
    config.select_minecraft_root(name)?;
    config.save().await?;
    println!("已设为当前目录：{name}");
    Ok(())
}
