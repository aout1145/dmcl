//! `account set-default` —— 把某个账户设为默认账户。

use anyhow::{anyhow, Result};

use crate::config::Config;

/// `dacite account set-default <id>`。
pub(crate) async fn run(id: &str, config: &mut Config) -> Result<()> {
    if !config.accounts.contains_key(id) {
        return Err(anyhow!("账户不存在：{id}"));
    }
    config.launch.account = Some(id.to_string());
    config.save().await?;
    println!("已设为当前账户：{id}");
    Ok(())
}
