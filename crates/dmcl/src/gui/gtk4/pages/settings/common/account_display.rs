//! 账户列表共用的展示文案。

use crate::config::AccountConfig;

/// 账户的玩家名，用于列表展示。
pub(crate) fn account_username(account: &AccountConfig) -> &str {
    match account {
        AccountConfig::Offline { username, .. } | AccountConfig::Microsoft { username, .. } => {
            username
        }
    }
}

/// 账户类型，显示在 ID 下方。
pub(crate) fn account_type_label(account: &AccountConfig) -> &'static str {
    match account {
        AccountConfig::Offline { .. } => "离线账户",
        AccountConfig::Microsoft { .. } => "微软账户",
    }
}
