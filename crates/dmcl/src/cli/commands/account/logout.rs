//! `account logout` —— 从配置删除账户；微软账户同时清理系统钥匙串里的凭据。

use anyhow::{Result, anyhow};

use crate::config::{AccountConfig, Config, KeyringTokenStore};

/// `dacite account logout <id-or-username>`。
///
/// 先删配置并保存，再尽力清理钥匙串：凭据库不可用时账户仍然能删掉，
/// 只是留一条无主凭据；新账户使用新的账户记录 id，不会复用这个钥匙串条目。
pub(crate) async fn run(selector: &str, config: &mut Config) -> Result<()> {
    let id = config.resolve_account_id(selector)?.to_string();
    let account = config
        .account(&id)
        .cloned()
        .ok_or_else(|| anyhow!("账户不存在：{selector}"))?;

    config.remove_account(&id)?;
    config.save().await?;
    println!("已删除账户：{id}");

    if matches!(account, AccountConfig::Microsoft { .. })
        && let Err(err) = KeyringTokenStore::new(&id).delete().await
    {
        eprintln!("警告：已删除账户，但清理系统钥匙串凭据失败：{err:#}");
    }
    Ok(())
}
