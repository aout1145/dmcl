//! `account list` —— 列出全部账户，默认账户用 `*` 标出。

use anyhow::Result;

use crate::cli::commands::print_item;
use crate::config::{AccountConfig, Config};

/// `dacite account list`。
pub(crate) fn run(config: &Config) -> Result<()> {
    if config.accounts.is_empty() {
        println!("还没有账户，用 dacite account login 添加。");
        return Ok(());
    }
    for account in &config.accounts {
        let selected = config.launch.account.as_deref() == Some(account.id());
        let (username, details) = summary(account);
        print_item(selected, username, &details);
    }
    Ok(())
}

/// 主名称用玩家名；类型与账户记录 id 写在淡色说明里，供 CLI 识别账户。
fn summary(account: &AccountConfig) -> (&str, String) {
    let (kind, username) = match account {
        AccountConfig::Offline { username, .. } => ("离线", username),
        AccountConfig::Microsoft { username, .. } => ("微软", username),
    };
    (username, format!("{kind} {}", account.id()))
}
