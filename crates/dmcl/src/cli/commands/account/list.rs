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
    for (id, account) in &config.accounts {
        let selected = config.launch.account.as_deref() == Some(id.as_str());
        let (username, details) = summary(account, id);
        print_item(selected, username, &details);
    }
    Ok(())
}

/// 主名称用玩家名；账户键与玩家名不同的时候才写进淡色说明。
///
/// `set-default` / `logout` 用的是账户键，重名账户必须能看出要传哪个。
fn summary<'a>(account: &'a AccountConfig, id: &str) -> (&'a str, String) {
    let (kind, username) = match account {
        AccountConfig::Offline { username } => ("离线", username),
        AccountConfig::Microsoft { username, .. } => ("微软", username),
    };
    let details = if id == username {
        kind.to_string()
    } else {
        format!("{kind} {id}")
    };
    (username, details)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_lists_the_type_and_the_key_only_when_it_differs() {
        let offline = AccountConfig::Offline {
            username: "Steve".to_string(),
        };
        let microsoft = AccountConfig::Microsoft {
            username: "Alex".to_string(),
            uuid: "069a79f444e94726a5befca90e38aaf5".to_string(),
        };

        assert_eq!(summary(&offline, "Steve"), ("Steve", "离线".to_string()));
        assert_eq!(
            summary(&offline, "Steve-2"),
            ("Steve", "离线 Steve-2".to_string())
        );
        assert_eq!(summary(&microsoft, "Alex"), ("Alex", "微软".to_string()));
    }
}
