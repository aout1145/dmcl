//! `account set-default` —— 把某个账户设为默认账户。

use anyhow::Result;

use crate::config::Config;

/// `dacite account set-default <id-or-username>`。
pub(crate) async fn run(selector: &str, config: &mut Config) -> Result<()> {
    let id = config.resolve_account_id(selector)?.to_string();
    config.launch.account = Some(id.clone());
    config.save().await?;
    println!("已设为当前账户：{id}");
    Ok(())
}
