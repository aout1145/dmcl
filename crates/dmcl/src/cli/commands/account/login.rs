//! `account login` —— 微软设备代码登录或添加离线账户。

use anyhow::{anyhow, Result};
use clap::ValueEnum;
use dmcl_account::{
    device_code_login, DeviceCodePresenter, DeviceCodePrompt, RefreshTokenStore, StoredCredential,
};

use crate::config::{unique_account_name, AccountConfig, Config, KeyringTokenStore};

/// `--type` 的取值。
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LoginType {
    /// 微软账户（设备代码流）
    Microsoft,
    /// 离线账户
    Offline,
}

/// 把设备代码打印到终端。
struct TerminalPresenter;

impl DeviceCodePresenter for TerminalPresenter {
    fn present(&self, prompt: &DeviceCodePrompt) {
        println!();
        println!(
            "请在浏览器打开 {}，输入代码：{}",
            prompt.verification_uri, prompt.user_code
        );
        println!(
            "代码 {} 秒内有效；登录完成后会自动继续。",
            prompt.expires_in
        );
        println!();
    }
}

/// `dacite account login [--type=...] [--username ...]`。
///
/// 账户键按玩家名生成，重名时加后缀，绝不覆盖已有条目。
pub(crate) async fn run(
    kind: LoginType,
    username: Option<&str>,
    config: &mut Config,
) -> Result<()> {
    match kind {
        LoginType::Microsoft => login_microsoft(username, config).await,
        LoginType::Offline => login_offline(username, config).await,
    }
}

/// 微软账户：玩家名来自登录结果，不能用 `--username` 指定。
async fn login_microsoft(username: Option<&str>, config: &mut Config) -> Result<()> {
    if username.is_some() {
        return Err(anyhow!(
            "微软账户的玩家名由登录结果决定，不能使用 --username"
        ));
    }

    // 先确认凭据库可用，别让用户走完浏览器流程才发现 token 存不了。
    KeyringTokenStore::ensure_available().await?;

    let login = device_code_login(&TerminalPresenter).await?;
    let key = unique_account_name(&config.accounts, &login.account.username);

    // 先写钥匙串：失败时配置保持不变，不会留下一个指向空凭据的账户。
    KeyringTokenStore::new(&key)
        .save(&StoredCredential {
            uuid: login.account.uuid.clone(),
            refresh_token: login.refresh_token,
        })
        .await?;

    config.accounts.insert(
        key.clone(),
        AccountConfig::Microsoft {
            username: login.account.username.clone(),
            uuid: login.account.uuid.clone(),
        },
    );
    let selected = config.launch.account.is_none();
    if selected {
        config.launch.account = Some(key.clone());
    }
    config.save().await?;

    println!("已登录：{}（账户「{key}」）", login.account.username);
    if selected {
        println!("已设为当前账户。");
    }
    Ok(())
}

/// 离线账户：`--username` 是玩家名，账户键由它按重名规则生成。
async fn login_offline(username: Option<&str>, config: &mut Config) -> Result<()> {
    let username = match username.map(str::trim) {
        Some(username) if !username.is_empty() => username,
        Some(_) => return Err(anyhow!("玩家名不能为空")),
        None => return Err(anyhow!("离线登录需要用 --username 指定玩家名")),
    };
    let key = unique_account_name(&config.accounts, username);
    let selected = config.launch.account.is_none();

    config.add_account(
        &key,
        AccountConfig::Offline {
            username: username.to_string(),
        },
    )?;
    config.save().await?;

    println!("已添加离线账户：{username}（账户「{key}」）");
    if selected {
        println!("已设为当前账户。");
    }
    Ok(())
}
