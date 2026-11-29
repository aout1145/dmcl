//! `account list` —— 列出全部账户，默认账户用 `*` 标出。

use anyhow::Result;
use dialoguer::console::Style;

use crate::config::{AccountConfig, Config};

/// `dacite account list`。
pub(crate) fn run(config: &Config) -> Result<()> {
    if config.accounts.is_empty() {
        println!("还没有账户，用 dacite account login 添加。");
        return Ok(());
    }
    for (id, account) in &config.accounts {
        let marker = if config.launch.account.as_deref() == Some(id.as_str()) {
            '*'
        } else {
            ' '
        };
        println!(
            "{marker} {id} {}",
            Style::new().dim().apply_to(summary(account))
        );
    }
    Ok(())
}

/// 账户类型与玩家名，和 `list` 里版本名后面的说明同一风格。
fn summary(account: &AccountConfig) -> String {
    let (kind, username) = match account {
        AccountConfig::Offline { username } => ("离线", username),
        AccountConfig::Microsoft { username, .. } => ("微软", username),
    };
    format!("{kind} {username}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_lists_the_type_and_username() {
        let offline = AccountConfig::Offline {
            username: "Steve".to_string(),
        };
        assert_eq!(summary(&offline), "离线 Steve");

        let microsoft = AccountConfig::Microsoft {
            username: "Alex".to_string(),
            uuid: "069a79f444e94726a5befca90e38aaf5".to_string(),
        };
        assert_eq!(summary(&microsoft), "微软 Alex");
    }
}
