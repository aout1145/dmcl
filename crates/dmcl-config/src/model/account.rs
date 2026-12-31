//! `accounts` 数组、账户登录源与系统钥匙串凭据。

use std::sync::Arc;

use anyhow::{Result, anyhow};
use dmcl_account::{
    AccountSource, MicrosoftAccountSource, OfflineAccountSource, RefreshTokenStore,
    StoredCredential, offline_uuid,
};
use serde::{Deserialize, Serialize};

use crate::Config;
use crate::model::launch::LaunchConfig;
use crate::warning::{ConfigWarning, WarningAction};

/// 系统钥匙串里区分 dmcl 凭据的服务名；用户名是账户记录 id。
const KEYRING_SERVICE: &str = "dmcl-v2";

/// 账户记录 ID 的前缀；与 HMCL 的 `account:<uuid>` 形式一致。
pub const ACCOUNT_ID_PREFIX: &str = "account";

/// 一个账户条目。
///
/// `id` 是启动器为账户记录生成的稳定标识（`account:<UUIDv7>`），`launch.account`、实例
/// 覆盖和系统钥匙串都引用它；`uuid` 是 Minecraft 档案 UUID，玩家名与 uuid 刷新变化时
/// 账户记录标识不变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AccountConfig {
    Offline {
        id: String,
        uuid: String,
        username: String,
    },
    Microsoft {
        id: String,
        uuid: String,
        username: String,
    },
}

/// 规范化账户记录 id：必须是 `account:<uuid>`，输出统一的小写连字符形式。
pub fn normalize_account_id(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let rest = raw.strip_prefix(ACCOUNT_ID_PREFIX)?.strip_prefix(':')?;
    let uuid = uuid::Uuid::parse_str(rest).ok()?;
    Some(format!("{ACCOUNT_ID_PREFIX}:{}", uuid.hyphenated()))
}

/// 规范化 Minecraft 档案 uuid：必须是合法 UUID，输出统一的小写连字符形式。
pub fn normalize_account_uuid(raw: &str) -> Option<String> {
    let uuid = uuid::Uuid::parse_str(raw.trim()).ok()?;
    Some(uuid.hyphenated().to_string())
}

/// 生成一个新的账户记录 id。
pub fn new_account_id() -> String {
    format!("{ACCOUNT_ID_PREFIX}:{}", uuid::Uuid::now_v7().hyphenated())
}

impl AccountConfig {
    /// 生成新的账户记录 id。
    pub fn new_id() -> String {
        new_account_id()
    }

    /// 由玩家名构造离线账户；离线 uuid 按官方规则由用户名派生。
    pub fn offline(username: impl Into<String>) -> Self {
        let username = username.into();
        let uuid = offline_uuid(&username);
        Self::Offline {
            id: new_account_id(),
            uuid,
            username,
        }
    }

    /// 构造 Microsoft 账户并生成新的账户记录 id。
    pub fn microsoft(uuid: impl Into<String>, username: impl Into<String>) -> Self {
        Self::Microsoft {
            id: new_account_id(),
            uuid: uuid.into(),
            username: username.into(),
        }
    }

    /// 账户记录的稳定标识。
    pub fn id(&self) -> &str {
        match self {
            Self::Offline { id, .. } | Self::Microsoft { id, .. } => id,
        }
    }

    /// Minecraft 档案 UUID。
    pub fn uuid(&self) -> &str {
        match self {
            Self::Offline { uuid, .. } | Self::Microsoft { uuid, .. } => uuid,
        }
    }

    /// 玩家名。
    pub fn username(&self) -> &str {
        match self {
            Self::Offline { username, .. } | Self::Microsoft { username, .. } => username,
        }
    }

    fn set_id(&mut self, next: String) {
        match self {
            Self::Offline { id, .. } | Self::Microsoft { id, .. } => *id = next,
        }
    }

    fn set_uuid(&mut self, next: String) {
        match self {
            Self::Offline { uuid, .. } | Self::Microsoft { uuid, .. } => *uuid = next,
        }
    }

    /// 把这个配置条目变成一个登录源。
    pub fn source(&self) -> Arc<dyn AccountSource> {
        match self {
            Self::Offline { username, .. } => Arc::new(OfflineAccountSource::new(username.clone())),
            Self::Microsoft { id, uuid, username } => Arc::new(MicrosoftAccountSource::new(
                username.clone(),
                uuid.clone(),
                Arc::new(KeyringTokenStore::new(id)),
            )),
        }
    }
}

/// 用系统钥匙串保存某个微软账户的凭据。
///
/// 钥匙串调用是阻塞的，放进 `spawn_blocking`，不占异步运行时的工作线程。
pub struct KeyringTokenStore {
    name: String,
}

impl KeyringTokenStore {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }

    /// 在开始交互式登录前确认系统凭据库可用，免得用户走完浏览器流程才发现存不了。
    pub async fn ensure_available() -> Result<()> {
        tokio::task::spawn_blocking(|| match keyring::Entry::store_status() {
            Ok(()) => Ok(()),
            Err(err) => Err(keyring_unavailable(err)),
        })
        .await
        .map_err(|err| anyhow!("钥匙串操作异常终止：{err}"))?
    }
}

#[async_trait::async_trait]
impl RefreshTokenStore for KeyringTokenStore {
    async fn load(&self) -> Result<Option<StoredCredential>> {
        let name = self.name.clone();
        tokio::task::spawn_blocking(move || {
            let entry = keyring_entry(&name)?;
            match entry.get_password() {
                Ok(stored) => {
                    let credential = serde_json::from_str(&stored)
                        .map_err(|_| anyhow!("系统钥匙串里的登录凭据无效"))?;
                    Ok(Some(credential))
                }
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(err) => Err(anyhow!("无法读取系统钥匙串中的登录凭据：{err}")),
            }
        })
        .await
        .map_err(|err| anyhow!("钥匙串操作异常终止：{err}"))?
    }

    async fn save(&self, credential: &StoredCredential) -> Result<()> {
        let name = self.name.clone();
        let credential = credential.clone();
        let stored = serde_json::to_string(&credential)
            .map_err(|err| anyhow!("无法序列化登录凭据：{err}"))?;
        tokio::task::spawn_blocking(move || {
            let entry = keyring_entry(&name)?;
            entry
                .set_password(&stored)
                .map_err(|err| anyhow!("无法写入系统钥匙串：{err}"))
        })
        .await
        .map_err(|err| anyhow!("钥匙串操作异常终止：{err}"))?
    }
}

impl KeyringTokenStore {
    /// 删除这个账户的登录凭据；本来就没有条目时视为成功。
    pub async fn delete(&self) -> Result<()> {
        let name = self.name.clone();
        tokio::task::spawn_blocking(move || {
            let entry = keyring_entry(&name)?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(err) => Err(anyhow!("无法删除系统钥匙串中的登录凭据：{err}")),
            }
        })
        .await
        .map_err(|err| anyhow!("钥匙串操作异常终止：{err}"))?
    }
}

/// 打开钥匙串条目；没有可用的系统凭据库时给一条能照着排查的错误。
fn keyring_entry(name: &str) -> Result<keyring::Entry> {
    if let Err(err) = keyring::Entry::store_status() {
        return Err(keyring_unavailable(err));
    }
    keyring::Entry::new(KEYRING_SERVICE, name).map_err(|err| {
        anyhow!(
            "无法访问系统钥匙串：{err}。请确认系统凭据服务可用（Linux 需要 Secret Service，例如 gnome-keyring 或 KWallet）"
        )
    })
}

fn keyring_unavailable(err: impl std::fmt::Display) -> anyhow::Error {
    anyhow!(
        "系统钥匙串不可用：{err}。请确认系统凭据服务已启动（Linux 需要 Secret Service，例如 gnome-keyring 或 KWallet）"
    )
}

/// 校验账户数组：id 格式正确且唯一、uuid 非空且唯一；坏条目丢弃并告警。
pub(super) fn validate_accounts(accounts: &mut Vec<AccountConfig>) -> Vec<ConfigWarning> {
    let mut warnings = Vec::new();
    let mut checked: Vec<AccountConfig> = Vec::with_capacity(accounts.len());
    for (index, mut account) in std::mem::take(accounts).into_iter().enumerate() {
        let raw_id = account.id();
        let Some(id) = normalize_account_id(raw_id) else {
            warnings.push(ConfigWarning {
                path: Some(format!("accounts[{index}]")),
                action: WarningAction::Ignored,
                reason: format!("id 不合法：{raw_id}（应为 account:<uuid>）"),
            });
            continue;
        };
        account.set_id(id.clone());
        let raw_uuid = account.uuid().trim().to_string();
        if raw_uuid.is_empty() {
            warnings.push(ConfigWarning {
                path: Some(format!("accounts[{index}]")),
                action: WarningAction::Ignored,
                reason: "uuid 不能为空".to_string(),
            });
            continue;
        }
        let Some(uuid) = normalize_account_uuid(&raw_uuid) else {
            warnings.push(ConfigWarning {
                path: Some(format!("accounts[{index}]")),
                action: WarningAction::Ignored,
                reason: format!("uuid 不合法：{raw_uuid}（应为 UUID）"),
            });
            continue;
        };
        account.set_uuid(uuid.clone());
        if checked.iter().any(|existing| existing.id() == id) {
            warnings.push(ConfigWarning {
                path: Some(format!("accounts[{index}]")),
                action: WarningAction::Ignored,
                reason: format!("id 重复：{id}"),
            });
            continue;
        }
        if checked.iter().any(|existing| existing.uuid() == uuid) {
            warnings.push(ConfigWarning {
                path: Some(format!("accounts[{index}]")),
                action: WarningAction::Ignored,
                reason: format!("uuid 重复：{uuid}"),
            });
            continue;
        }
        checked.push(account);
    }
    *accounts = checked;
    warnings
}

/// `launch.account` 指向不存在的 id 时回退为未选择。
pub(super) fn validate_selection(
    launch: &mut LaunchConfig,
    accounts: &[AccountConfig],
) -> Vec<ConfigWarning> {
    let mut warnings = Vec::new();
    if let Some(id) = launch.account.clone()
        && !accounts.iter().any(|account| account.id() == id)
    {
        launch.account = None;
        warnings.push(ConfigWarning {
            path: Some("launch.account".to_string()),
            action: WarningAction::Repaired,
            reason: format!("指向的账户不存在：{id}，已改为未选择"),
        });
    }
    warnings
}

impl Config {
    /// 按账户记录 id 找账户。
    pub fn account(&self, id: &str) -> Option<&AccountConfig> {
        self.accounts.iter().find(|account| account.id() == id)
    }

    /// 把用户输入的账户记录 id 或唯一用户名解析成账户记录 id。
    pub fn resolve_account_id(&self, selector: &str) -> Result<&str> {
        if let Some(account) = self.account(selector) {
            return Ok(account.id());
        }
        let matches: Vec<&AccountConfig> = self
            .accounts
            .iter()
            .filter(|account| account.username() == selector)
            .collect();
        match matches.as_slice() {
            [account] => Ok(account.id()),
            [] => Err(anyhow!("账户不存在：{selector}")),
            _ => {
                let ids: Vec<&str> = matches.iter().map(|account| account.id()).collect();
                Err(anyhow!(
                    "存在多个玩家名为「{selector}」的账户，请改用账户 id：{}",
                    ids.join("、")
                ))
            }
        }
    }

    /// 新增账户；id 必须合法且不重复，uuid 不能为空且不重复。还没有默认账户时设为默认。
    pub fn add_account(&mut self, mut account: AccountConfig) -> Result<()> {
        let Some(id) = normalize_account_id(account.id()) else {
            return Err(anyhow!(
                "账户 id 不合法：{}（应为 account:<uuid>）",
                account.id()
            ));
        };
        let raw_uuid = account.uuid().trim().to_string();
        if raw_uuid.is_empty() {
            return Err(anyhow!("账户 uuid 不能为空"));
        }
        let Some(uuid) = normalize_account_uuid(&raw_uuid) else {
            return Err(anyhow!("账户 uuid 不合法：{raw_uuid}（应为 UUID）"));
        };
        if self.account(&id).is_some() {
            return Err(anyhow!("已存在相同 id 的账户：{id}"));
        }
        if self.accounts.iter().any(|existing| existing.uuid() == uuid) {
            return Err(anyhow!("已存在相同 uuid 的账户：{uuid}"));
        }
        account.set_id(id.clone());
        account.set_uuid(uuid);
        self.accounts.push(account);
        if self.launch.account.is_none() {
            self.launch.account = Some(id);
        }
        Ok(())
    }

    /// 更新某个 Microsoft 账户的玩家名与档案 uuid；账户记录 id 与所有引用保持不变。
    pub fn update_microsoft_account(
        &mut self,
        id: &str,
        username: String,
        uuid: String,
    ) -> Result<()> {
        let Some(index) = self.accounts.iter().position(|account| account.id() == id) else {
            return Err(anyhow!("账户不存在：{id}"));
        };
        if !matches!(self.accounts[index], AccountConfig::Microsoft { .. }) {
            return Err(anyhow!("账户「{id}」不是 Microsoft 账户"));
        }
        let raw_uuid = uuid.trim().to_string();
        let Some(uuid) = normalize_account_uuid(&raw_uuid) else {
            return Err(anyhow!("账户 uuid 不合法：{raw_uuid}（应为 UUID）"));
        };
        if self
            .accounts
            .iter()
            .enumerate()
            .any(|(other, account)| other != index && account.uuid() == uuid)
        {
            return Err(anyhow!("已存在相同 uuid 的账户：{uuid}"));
        }
        self.accounts[index] = AccountConfig::Microsoft {
            id: id.to_string(),
            uuid,
            username,
        };
        Ok(())
    }

    /// 把账户移动到 `to`（移动后的下标）；默认账户与其他引用都按账户记录 id 保持。
    pub fn move_account(&mut self, id: &str, to: usize) -> Result<()> {
        let from = self
            .accounts
            .iter()
            .position(|account| account.id() == id)
            .ok_or_else(|| anyhow!("账户不存在：{id}"))?;
        if to >= self.accounts.len() {
            return Err(anyhow!("目标位置超出范围：{to}"));
        }
        if from == to {
            return Ok(());
        }
        let account = self.accounts.remove(from);
        self.accounts.insert(to, account);
        Ok(())
    }

    /// 删除账户；删掉的正好是默认账户时把 `launch.account` 清空。
    pub fn remove_account(&mut self, id: &str) -> Result<()> {
        let Some(index) = self.accounts.iter().position(|account| account.id() == id) else {
            return Err(anyhow!("账户不存在：{id}"));
        };
        self.accounts.remove(index);
        if self.launch.account.as_deref() == Some(id) {
            self.launch.account = None;
        }
        Ok(())
    }

    /// 按 `launch.account` 取一个账户登录源。
    ///
    /// 没有选择账户（`null`）或指向不存在的 id 时返回错误，不静默使用默认账户。
    pub fn selected_account_source(&self, launch: &LaunchConfig) -> Result<Arc<dyn AccountSource>> {
        let id = launch
            .account
            .as_deref()
            .ok_or_else(|| anyhow!("实例没有选择账户（launch.account 为 null），请编辑配置"))?;
        let account = self
            .account(id)
            .ok_or_else(|| anyhow!("配置项「launch.account」指向的账户不存在：{id}"))?;
        Ok(account.source())
    }
}
