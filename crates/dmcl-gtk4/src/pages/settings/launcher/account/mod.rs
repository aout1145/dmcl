//! 首选项里的「账户」分类：账户列表、添加离线账户、微软登录与删除。

mod dialog;
mod row;

use std::collections::HashSet;
use std::rc::Rc;

use dmcl_account::{Account, RefreshTokenStore, requires_login};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::prelude::*;

use crate::app::{ConfigRef, PageToast, Shell, config_store};
use crate::pages::settings::common::{account_username, drag_list};
use crate::widgets::account_login::{LoginMsg, LoginPurpose, MicrosoftLogin};
use dmcl_config::{AccountConfig, Config, KeyringTokenStore};

use self::dialog::{OfflineDialog, OfflineDialogOut};
use self::row::{AccountRow, AccountRowInit, AccountRowMsg, AccountRowOut};

/// 「账户」分类收到的消息。
#[derive(Debug)]
pub(crate) enum AccountMsg {
    /// 共享配置变了：重新读取账户表。
    ConfigChanged,
    /// 打开添加离线账户的对话框。
    AddOffline,
    /// 添加离线账户的对话框确认了玩家名。
    SaveOffline(String),
    /// 添加离线账户的对话框关闭了。
    DialogClosed,
    /// 开始 Microsoft 设备代码登录。
    LoginMicrosoft,
    /// 登录窗口的提示、结果或关闭事件。
    Login(Box<LoginMsg>),
    /// 把某个账户设为默认（写入 `launch.account`）。
    SetDefault(String),
    /// 强制刷新某个微软账户的会话与档案信息。
    RefreshAccount(String),
    /// 拖动排序。
    MoveAccount(drag_list::DragMove),
    /// 请求删除某个账户（先弹确认框）。
    Remove(String),
    /// 确认框里点了删除。
    RemoveConfirmed(String),
}

/// 强制刷新账户失败的原因；缺少凭据或 refresh token 失效需要直接重新登录。
#[derive(Debug)]
pub(crate) enum RefreshError {
    LoginRequired,
    Other(String),
}

/// 「账户」分类的后台命令结果。
#[derive(Debug)]
pub(crate) enum AccountCmd {
    RefreshDone {
        key: String,
        result: Result<Account, RefreshError>,
    },
    CredentialSaved {
        /// 重新登录时被更新的旧账户 id；新增账户为 `None`。
        old_id: Option<String>,
        /// 新增账户时生成的账户记录 id。
        id: String,
        username: String,
        uuid: String,
        error: Option<String>,
    },
    KeyringCleanupDone(Option<String>),
}

pub(crate) struct AccountPage {
    config: ConfigRef,
    shell: Rc<Shell>,
    /// 页面级提示：只有首选项可见时才显示。
    page_toast: PageToast,
    /// 每个账户一行；由配置顺序决定先后。
    accounts: FactoryVecDeque<AccountRow>,
    /// 微软设备代码登录窗口与后台任务。
    login: MicrosoftLogin,
    /// 正在强制刷新的账户记录 id；刷新中的行刷新按钮置灰。
    refreshing: HashSet<String>,
    /// 当前打开的添加离线账户对话框；同一时间只允许一个。
    dialog: Option<Controller<OfflineDialog>>,
}

#[relm4::component(pub(crate))]
impl Component for AccountPage {
    type Init = Rc<Shell>;
    type Input = AccountMsg;
    type Output = ();
    type CommandOutput = AccountCmd;

    view! {
        adw::PreferencesPage {
            #[local_ref]
            accounts_group -> adw::PreferencesGroup {},

            add = &adw::PreferencesGroup {
                add = &adw::ButtonRow {
                    set_title: "添加离线账户",
                    set_start_icon_name: Some("contact-new-symbolic"),
                    connect_activated[sender] => move |_| {
                        sender.input(AccountMsg::AddOffline);
                    },
                },

                add = &adw::ButtonRow {
                    set_title: "登录微软账户",
                    set_start_icon_name: Some("web-browser-symbolic"),
                    #[watch]
                    set_sensitive: !model.login_active(),
                    connect_activated[sender] => move |_| {
                        sender.input(AccountMsg::LoginMicrosoft);
                    },
                },
            },
        }
    }

    fn init(
        shell: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let config = config_store::store().config();
        config.subscribe(sender.input_sender(), |_| AccountMsg::ConfigChanged);
        let group = adw::PreferencesGroup::builder()
            .title("账户")
            .description("管理启动器可用的账户。")
            .build();

        let accounts = FactoryVecDeque::builder().launch(group).forward(
            sender.input_sender(),
            |out| match out {
                AccountRowOut::SetDefault(key) => AccountMsg::SetDefault(key),
                AccountRowOut::Refresh(key) => AccountMsg::RefreshAccount(key),
                AccountRowOut::Remove(key) => AccountMsg::Remove(key),
                AccountRowOut::Move(mv) => AccountMsg::MoveAccount(mv),
            },
        );

        let mut model = AccountPage {
            config,
            shell,
            page_toast: PageToast::new(&root_widget),
            accounts,
            login: MicrosoftLogin::new(),
            refreshing: HashSet::new(),
            dialog: None,
        };
        let accounts_group = model.accounts.widget();
        let widgets = view_output!();
        model.reload();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            AccountMsg::ConfigChanged => self.reload(),
            AccountMsg::AddOffline => self.open_offline_dialog(&sender),
            AccountMsg::SaveOffline(username) => {
                let account = AccountConfig::offline(username);
                self.update_config(move |config| config.add_account(account));
                self.reload();
            }
            AccountMsg::DialogClosed => self.dialog = None,
            AccountMsg::LoginMicrosoft => self.start_microsoft_login(LoginPurpose::Add, &sender),
            AccountMsg::Login(message) => self.handle_login(*message, &sender),
            AccountMsg::MoveAccount(mv) => self.move_account(mv),
            AccountMsg::SetDefault(key) => {
                {
                    let config = self.config.read();
                    if config.launch.account.as_deref() == Some(key.as_str()) {
                        return;
                    }
                }
                self.update_config(|config| {
                    config.launch.account = Some(key);
                    Ok(())
                });
                self.reload();
            }
            AccountMsg::Remove(key) => {
                let account = self.config.read().account(&key).cloned();
                let Some(account) = account else {
                    return;
                };
                confirm_remove(
                    key,
                    account_username(&account),
                    sender.input_sender().clone(),
                );
            }
            AccountMsg::RefreshAccount(key) => self.start_account_refresh(key, &sender),
            AccountMsg::RemoveConfirmed(key) => {
                let account = self.config.read().account(&key).cloned();
                let Some(account) = account else {
                    return;
                };
                self.update_config(|config| config.remove_account(&key));
                self.reload();
                if matches!(account, AccountConfig::Microsoft { .. }) {
                    sender.oneshot_command(async move {
                        let error = KeyringTokenStore::new(key)
                            .delete()
                            .await
                            .err()
                            .map(|err| format!("{err:#}"));
                        AccountCmd::KeyringCleanupDone(error)
                    });
                }
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            AccountCmd::RefreshDone { key, result } => {
                self.finish_account_refresh(&key, result, &sender)
            }
            AccountCmd::CredentialSaved {
                old_id,
                id,
                username,
                uuid,
                error,
            } => self.handle_credential_saved(old_id, id, username, uuid, error),
            AccountCmd::KeyringCleanupDone(Some(error)) => {
                self.toast(&format!("已删除账户，但清理系统钥匙串凭据失败：{error}"));
            }
            AccountCmd::KeyringCleanupDone(None) => {}
        }
    }
}

impl AccountPage {
    /// 按共享配置重建行。
    fn reload(&mut self) {
        let (accounts, default): (Vec<AccountConfig>, Option<String>) = {
            let config = self.config.read();
            (config.accounts.clone(), config.launch.account.clone())
        };

        let rows: Vec<AccountRowInit> = accounts
            .into_iter()
            .map(|account| {
                let uuid = account.id().to_string();
                let is_default = default.as_deref() == Some(uuid.as_str());
                let refreshing = self.refreshing.contains(&uuid);
                AccountRowInit {
                    key: uuid,
                    account,
                    is_default,
                    refreshing,
                }
            })
            .collect();

        let mut guard = self.accounts.guard();
        guard.clear();
        for row in rows {
            guard.push_back(row);
        }
    }

    /// 按拖动落点把源账户放到目标账户前或后。
    fn move_account(&mut self, mv: drag_list::DragMove) {
        let drag_list::DragMove {
            from,
            target,
            after,
        } = mv;
        if from == target {
            return;
        }

        let (from_index, target_index) = {
            let config = self.config.read();
            let Some(from_index) = config.accounts.iter().position(|a| a.id() == from) else {
                return;
            };
            let Some(target_index) = config.accounts.iter().position(|a| a.id() == target) else {
                return;
            };
            (from_index, target_index)
        };

        let to = drag_list::moved_index(from_index, target_index, after);
        if to == from_index {
            return;
        }

        self.update_config(|config| config.move_account(&from, to));
        self.reload();
    }

    fn login_active(&self) -> bool {
        self.login.is_active()
    }

    fn open_offline_dialog(&mut self, sender: &ComponentSender<Self>) {
        if self.dialog.is_some() {
            return;
        }
        let dialog = OfflineDialog::builder()
            .launch(())
            .forward(sender.input_sender(), |out| match out {
                OfflineDialogOut::Save(username) => AccountMsg::SaveOffline(username),
                OfflineDialogOut::Closed => AccountMsg::DialogClosed,
            });
        self.dialog = Some(dialog);
    }

    /// 改配置并异步落盘；失败时在页面上提示。
    fn update_config(&self, f: impl FnOnce(&mut Config) -> anyhow::Result<()>) {
        let mut error = None;
        let shell = self.shell.clone();
        let page_toast = self.page_toast.clone();
        config_store::store().update(
            |config| {
                if let Err(err) = f(config) {
                    error = Some(err);
                }
            },
            move |err| shell.page_toast(&page_toast, &format!("保存配置失败：{err:#}")),
        );
        if let Some(err) = error {
            self.toast(&format!("无法修改账户：{err:#}"));
        }
    }

    fn toast(&self, text: &str) {
        self.shell.page_toast(&self.page_toast, text);
    }

    /// 弹出登录窗口并在后台请求设备代码；提示代码和结果都回到本组件。
    fn start_microsoft_login(&mut self, purpose: LoginPurpose, sender: &ComponentSender<Self>) {
        if self.login.is_active() {
            return;
        }
        self.login.start(
            &self.shell,
            purpose,
            sender.input_sender().clone(),
            wrap_login,
        );
    }

    fn handle_login(&mut self, message: LoginMsg, sender: &ComponentSender<Self>) {
        match message {
            LoginMsg::Prompt { generation, prompt } => self.login.prompt(generation, &prompt),
            LoginMsg::Done { generation, result } => {
                let Some((purpose, result)) = self.login.finish(generation, result) else {
                    return;
                };
                match result {
                    Ok(login) => self.save_microsoft_login(login, purpose, sender),
                    Err(err) => self.toast(&format!("Microsoft 登录失败：{err}")),
                }
            }
            LoginMsg::Closed { generation } => {
                self.login.closed(generation);
            }
        }
    }

    /// 登录成功后先把凭据写进钥匙串，确认成功再写配置，避免留下指向空凭据的账户。
    fn save_microsoft_login(
        &self,
        login: dmcl_account::DeviceCodeLogin,
        purpose: LoginPurpose,
        sender: &ComponentSender<Self>,
    ) {
        let old_id = match purpose {
            LoginPurpose::Relogin(id) => Some(id),
            LoginPurpose::Add => None,
        };
        let id = old_id.clone().unwrap_or_else(AccountConfig::new_id);
        let username = login.account.username;
        let uuid = login.account.uuid;
        let credential = login.credential;

        sender.oneshot_command(async move {
            let error = KeyringTokenStore::new(&id)
                .save(&credential)
                .await
                .err()
                .map(|err| format!("{err:#}"));
            AccountCmd::CredentialSaved {
                old_id,
                id,
                username,
                uuid,
                error,
            }
        });
    }

    fn handle_credential_saved(
        &mut self,
        old_id: Option<String>,
        id: String,
        username: String,
        uuid: String,
        error: Option<String>,
    ) {
        if let Some(error) = error {
            self.toast(&format!("保存 Microsoft 登录凭据失败：{error}"));
            return;
        }
        let name = username.clone();
        if let Some(old_id) = old_id {
            self.update_config(move |config| {
                config.update_microsoft_account(&old_id, username, uuid)
            });
            self.reload();
            self.toast(&format!("已重新登录 Microsoft 账户：{name}"));
        } else {
            self.update_config(move |config| {
                config.add_account(AccountConfig::Microsoft { id, username, uuid })
            });
            self.reload();
            self.toast(&format!("已添加 Microsoft 账户：{name}"));
        }
    }

    /// 强制完整刷新一个微软账户：忽略缓存，成功后用最新档案更新配置里的名字与 uuid。
    fn start_account_refresh(&mut self, key: String, sender: &ComponentSender<Self>) {
        if self.refreshing.contains(&key) {
            return;
        }
        let account = self.config.read().account(&key).cloned();
        let Some(account @ AccountConfig::Microsoft { .. }) = account else {
            return;
        };

        self.refreshing.insert(key.clone());
        self.set_row_refreshing(&key, true);

        let source = account.source();
        sender.oneshot_command(async move {
            let result = source.force_refresh().await.map_err(|err| {
                if requires_login(&err) {
                    RefreshError::LoginRequired
                } else {
                    RefreshError::Other(format!("{err:#}"))
                }
            });
            AccountCmd::RefreshDone { key, result }
        });
    }

    fn finish_account_refresh(
        &mut self,
        key: &str,
        result: Result<Account, RefreshError>,
        sender: &ComponentSender<Self>,
    ) {
        self.refreshing.remove(key);
        self.set_row_refreshing(key, false);
        let account = self.config.read().account(key).cloned();
        let Some(account) = account else {
            return;
        };

        match result {
            Ok(account) => {
                let display_name = account.username.clone();
                let username = account.username;
                let uuid = account.uuid;
                let old_uuid = key.to_string();
                self.update_config(move |config| {
                    config.update_microsoft_account(&old_uuid, username, uuid)
                });
                self.reload();
                self.toast(&format!("已刷新 Microsoft 账户：{display_name}"));
            }
            Err(RefreshError::LoginRequired) => {
                if self.login.is_active() {
                    self.toast("请先完成或关闭当前登录窗口，再重新登录该账户");
                } else {
                    self.start_microsoft_login(LoginPurpose::Relogin(key.to_string()), sender);
                }
            }
            Err(RefreshError::Other(err)) => {
                self.toast(&format!(
                    "刷新 Microsoft 账户「{}」失败：{err}",
                    account_username(&account)
                ));
            }
        }
    }

    fn set_row_refreshing(&mut self, key: &str, refreshing: bool) {
        let index = {
            let guard = self.accounts.guard();
            guard.iter().position(|row| row.key() == key)
        };
        if let Some(index) = index {
            self.accounts
                .send(index, AccountRowMsg::SetRefreshing(refreshing));
        }
    }
}

fn wrap_login(message: LoginMsg) -> AccountMsg {
    AccountMsg::Login(Box::new(message))
}

/// 删除前的确认框；微软账户会说明凭据也会一起清理。
fn confirm_remove(key: String, username: &str, input: relm4::Sender<AccountMsg>) {
    let title = format!("删除账户「{username}」？");
    let dialog = adw::AlertDialog::new(Some(&title), None);
    dialog.set_heading_use_markup(false);
    dialog.add_response("cancel", "取消");
    dialog.add_response("delete", "删除");
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    dialog.connect_response(None, move |_, response| {
        if response == "delete" {
            let _ = input.send(AccountMsg::RemoveConfirmed(key.clone()));
        }
    });

    let parent = relm4::main_adw_application().active_window();
    dialog.present(parent.as_ref());
}
