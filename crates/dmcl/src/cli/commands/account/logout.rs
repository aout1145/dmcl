//! `account logout` —— 从配置删除账户；微软账户同时清理系统钥匙串里的凭据。

use anyhow::{anyhow, Result};

use crate::config::{AccountConfig, Config, KeyringTokenStore};

/// `dacite account logout <id>`。
///
/// 先删配置并保存，再尽力清理钥匙串：凭据库不可用时账户仍然能删掉，
/// 只是留一条无主凭据，下次注册同一个账户键会被覆盖。
pub(crate) async fn run(id: &str, config: &mut Config) -> Result<()> {
    let account = config
        .accounts
        .get(id)
        .cloned()
        .ok_or_else(|| anyhow!("账户不存在：{id}"))?;

    config.remove_account(id)?;
    config.save().await?;
    println!("已删除账户：{id}");

    if matches!(account, AccountConfig::Microsoft { .. }) {
        if let Err(err) = KeyringTokenStore::new(id).delete().await {
            eprintln!("警告：已删除账户，但清理系统钥匙串凭据失败：{err:#}");
        }
    }
    Ok(())
}
