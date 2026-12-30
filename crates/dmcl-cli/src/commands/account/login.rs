//! `account login` —— 微软设备代码登录或添加离线账户。

use anyhow::{Result, anyhow};
use clap::ValueEnum;
use dmcl_account::{DeviceCodePresenter, DeviceCodePrompt, RefreshTokenStore, device_code_login};

use dmcl_config::{AccountConfig, Config, KeyringTokenStore};

/// `--type` 的取值。
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LoginType {
    /// 微软账户（设备代码流）
    Microsoft,
    /// 离线账户
    Offline,
}

/// 把设备代码登录进展打印到终端。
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

    fn authorized(&self) {
        println!("已完成浏览器授权，正在获取 Minecraft 账户信息…");
    }
}

/// `dacite account login [--type=...] [--username ...]`。
///
/// 账户以 uuid 为标识：微软账户使用档案 uuid，离线账户使用由玩家名派生的离线 uuid。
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

/// 微软账户：uuid 来自登录结果，不能用 `--username` 指定。
async fn login_microsoft(username: Option<&str>, config: &mut Config) -> Result<()> {
    if username.is_some() {
        return Err(anyhow!(
            "微软账户的玩家名由登录结果决定，不能使用 --username"
        ));
    }

    // 先确认凭据库可用，别让用户走完浏览器流程才发现 token 存不了。
    KeyringTokenStore::ensure_available().await?;

    let login = device_code_login(&TerminalPresenter).await?;
    let username = login.account.username;
    let account = AccountConfig::microsoft(login.account.uuid, username.clone());
    let id = account.id().to_string();

    // 先写钥匙串：失败时配置保持不变，不会留下一个指向空凭据的账户。
    KeyringTokenStore::new(&id).save(&login.credential).await?;

    let selected = config.launch.account.is_none();
    config.add_account(account)?;
    config.save().await?;

    println!("已登录：{username}（账户 {id}）");
    if selected {
        println!("已设为当前账户。");
    }
    Ok(())
}

/// 离线账户：`--username` 是玩家名。
async fn login_offline(username: Option<&str>, config: &mut Config) -> Result<()> {
    let username = match username.map(str::trim) {
        Some(username) if !username.is_empty() => username,
        Some(_) => return Err(anyhow!("玩家名不能为空")),
        None => return Err(anyhow!("离线登录需要用 --username 指定玩家名")),
    };
    let selected = config.launch.account.is_none();
    let account = AccountConfig::offline(username);
    let id = account.id().to_string();

    config.add_account(account)?;
    config.save().await?;

    println!("已添加离线账户：{username}（账户 {id}）");
    if selected {
        println!("已设为当前账户。");
    }
    Ok(())
}
