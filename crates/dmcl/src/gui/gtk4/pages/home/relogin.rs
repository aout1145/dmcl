//! 主页的启动重登录流程：凭据失效时弹出登录窗口，成功后写回账户并重试启动。

use dmcl_account::{DeviceCodeLogin, RefreshTokenStore};
use relm4::prelude::*;

use crate::config::{AccountConfig, KeyringTokenStore, LaunchConfig};
use crate::gui::gtk4::app::config_store;
use crate::gui::gtk4::widgets::account_login::{LoginMsg, LoginPurpose};

use super::message::{HomeCmd, HomeMsg};
use super::state::ReloginTake;
use super::{HomePage, PendingRelogin};

impl HomePage {
    /// 启动链因账户未登录 / 凭据失效中止：清理启动状态，直接弹重新登录窗口并记住这次启动。
    pub(super) fn handle_launch_login_required(
        &mut self,
        name: String,
        token: u64,
        launch: LaunchConfig,
        sender: &ComponentSender<Self>,
    ) {
        match self.runtimes.take_for_relogin(&name, token) {
            ReloginTake::Ignore => return,
            ReloginTake::Cancelled => {
                self.sync_sections(false);
                return;
            }
            ReloginTake::Retry => self.sync_sections(false),
        }
        let Some(key) = launch.account.clone() else {
            return;
        };
        let is_microsoft = matches!(
            self.config.read().accounts.get(&key),
            Some(AccountConfig::Microsoft { .. })
        );
        if !is_microsoft {
            return;
        }
        if self.login.is_active() {
            self.shell
                .global_toast("请先完成或关闭当前的登录窗口，再重试启动");
            return;
        }
        self.relogin_generation = self.relogin_generation.wrapping_add(1);
        self.pending_relogin = Some(PendingRelogin { name, launch });
        self.login.start(
            &self.shell,
            LoginPurpose::Relogin(key),
            sender.input_sender().clone(),
            HomeMsg::Login,
        );
    }

    pub(super) fn handle_login(&mut self, message: LoginMsg, sender: &ComponentSender<Self>) {
        match message {
            LoginMsg::Prompt { generation, prompt } => self.login.prompt(generation, &prompt),
            LoginMsg::Done { generation, result } => {
                let Some((purpose, result)) = self.login.finish(generation, result) else {
                    return;
                };
                let LoginPurpose::Relogin(key) = purpose else {
                    return;
                };
                match result {
                    Ok(login) => self.save_relogin(key, login, sender),
                    Err(err) => {
                        self.pending_relogin = None;
                        self.relogin_generation = self.relogin_generation.wrapping_add(1);
                        self.shell.global_toast(&format!("重新登录失败：{err}"));
                    }
                }
            }
            LoginMsg::Closed { generation } => {
                if self.login.closed(generation) {
                    self.pending_relogin = None;
                    self.relogin_generation = self.relogin_generation.wrapping_add(1);
                }
            }
        }
    }

    fn save_relogin(
        &mut self,
        key: String,
        login: DeviceCodeLogin,
        sender: &ComponentSender<Self>,
    ) {
        let username = login.account.username.clone();
        let uuid = login.account.uuid.clone();
        let credential = login.credential;
        let generation = self.relogin_generation;
        sender.oneshot_command(async move {
            let error = KeyringTokenStore::new(&key)
                .save(&credential)
                .await
                .err()
                .map(|err| format!("{err:#}"));
            HomeCmd::ReloginCredentialSaved {
                generation,
                key,
                username,
                uuid,
                error,
            }
        });
    }

    pub(super) fn finish_relogin(
        &mut self,
        generation: u64,
        key: String,
        username: String,
        uuid: String,
        error: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        if generation != self.relogin_generation {
            return;
        }
        if let Some(error) = error {
            self.pending_relogin = None;
            self.relogin_generation = self.relogin_generation.wrapping_add(1);
            self.shell
                .global_toast(&format!("保存 Microsoft 登录凭据失败：{error}"));
            return;
        }

        let mut update_error = None;
        let shell = self.shell.clone();
        config_store::store().update(
            |config| {
                let Some(AccountConfig::Microsoft {
                    username: saved_name,
                    uuid: saved_uuid,
                }) = config.accounts.get_mut(&key)
                else {
                    update_error = Some(format!("账户「{key}」已不存在"));
                    return;
                };
                *saved_name = username;
                *saved_uuid = uuid;
            },
            move |err| shell.global_toast(&format!("保存配置失败：{err:#}")),
        );
        if let Some(error) = update_error {
            self.pending_relogin = None;
            self.shell.global_toast(&format!("无法更新账户：{error}"));
            return;
        }

        let Some(pending) = self.pending_relogin.take() else {
            return;
        };
        // 登录窗口关闭到凭据落盘之间用户已经手动启动了同一实例：不再重复启动。
        if self.runtimes.contains(&pending.name) {
            self.shell.global_toast("账户已重新登录");
            return;
        }
        self.shell
            .global_toast(&format!("已重新登录，正在重新启动「{}」", pending.name));
        let token = self.next_launch_token;
        self.next_launch_token = self.next_launch_token.wrapping_add(1);
        self.runtimes.start_config_load(pending.name.clone(), token);
        self.sync_sections(false);
        self.begin_start(pending.name, token, pending.launch, sender);
    }
}
