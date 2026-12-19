//! 首选项里的「账户」分类：账户列表、添加离线账户、微软登录与删除。

use std::collections::HashSet;
use std::rc::Rc;

use dmcl_account::{Account, DeviceCodeLogin, RefreshTokenStore, requires_login};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::prelude::*;

use crate::config::{AccountConfig, Config, KeyringTokenStore, unique_account_name};
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::settings::common::{account_type_label, account_username};
use crate::gui::gtk4::widgets::account_avatar::{AccountAvatar, start_account_avatar};
use crate::gui::gtk4::widgets::account_login::{LoginMsg, LoginPurpose, MicrosoftLogin};

/// 「账户」分类收到的消息。
#[derive(Debug)]
pub(crate) enum AccountMsg {
    /// 共享配置变了：重新读取账户表。
    ConfigChanged,
    /// 打开添加离线账户的对话框。
    AddOffline,
    /// 添加离线账户的对话框确认了玩家名。
    SaveOffline(String),
    /// 开始 Microsoft 设备代码登录。
    LoginMicrosoft,
    /// 登录窗口的提示、结果或关闭事件。
    Login(LoginMsg),
    /// 微软凭据已经写入钥匙串（或写入失败），可以更新配置了。
    MicrosoftCredentialSaved {
        key: String,
        username: String,
        uuid: String,
        /// true 表示覆盖已有账户的配置，false 表示新增账户。
        replacing: bool,
        error: Option<String>,
    },
    /// 把某个账户设为默认（写入 `launch.account`）。
    SetDefault(String),
    /// 强制刷新某个微软账户的会话与档案信息。
    RefreshAccount(String),
    /// 强制刷新结束。
    RefreshAccountDone {
        key: String,
        result: Result<Account, RefreshError>,
    },
    /// 请求删除某个账户（先弹确认框）。
    Remove(String),
    /// 确认框里点了删除。
    RemoveConfirmed(String),
    /// 账户已经删掉，但清理钥匙串凭据失败。
    KeyringCleanupFailed(String),
}

/// 强制刷新账户失败的原因；缺少凭据或 refresh token 失效需要直接重新登录。
#[derive(Debug)]
pub(crate) enum RefreshError {
    LoginRequired,
    Other(String),
}

pub(crate) struct AccountPage {
    config: ConfigRef,
    shell: Rc<Shell>,
    /// 页面级提示：只有首选项可见时才显示。
    page_toast: PageToast,
    /// 每个账户一行；由配置顺序决定先后。
    accounts: FactoryVecDeque<AccountRow>,
    /// 固定在列表最后的「添加账户」行。
    actions_row: adw::ActionRow,
    /// 微软登录按钮；登录进行时置灰。
    login_button: gtk::Button,
    /// 微软设备代码登录窗口与后台任务。
    login: MicrosoftLogin,
    /// 正在强制刷新的账户键；刷新中的行刷新按钮置灰。
    refreshing: HashSet<String>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for AccountPage {
    type Init = Rc<Shell>;
    type Input = AccountMsg;
    type Output = ();

    view! {
        adw::PreferencesPage {
            #[local_ref]
            accounts_group -> adw::PreferencesGroup {},
        }
    }

    fn init(
        shell: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let config = config_store::store().config();
        let group = adw::PreferencesGroup::builder()
            .title("账户")
            .description("管理启动器可用的账户。")
            .build();

        let accounts = FactoryVecDeque::builder().launch(group.clone()).forward(
            sender.input_sender(),
            |out| match out {
                AccountRowOut::SetDefault(key) => AccountMsg::SetDefault(key),
                AccountRowOut::Refresh(key) => AccountMsg::RefreshAccount(key),
                AccountRowOut::Remove(key) => AccountMsg::Remove(key),
            },
        );

        let add_button = gtk::Button::with_label("添加离线账户");
        add_button.add_css_class("flat");
        add_button.connect_clicked({
            let sender = sender.clone();
            move |_| sender.input(AccountMsg::AddOffline)
        });

        let login_button = gtk::Button::with_label("登录微软账户");
        login_button.add_css_class("flat");
        login_button.connect_clicked(move |_| sender.input(AccountMsg::LoginMicrosoft));

        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        actions.set_halign(gtk::Align::End);
        actions.set_valign(gtk::Align::Center);
        actions.append(&add_button);
        actions.append(&login_button);

        let actions_row = adw::ActionRow::builder().title("添加账户").build();
        actions_row.set_activatable(false);
        actions_row.add_suffix(&actions);
        group.add(&actions_row);

        let mut model = AccountPage {
            config,
            shell,
            page_toast: PageToast::new(&root_widget),
            accounts,
            actions_row,
            login_button,
            login: MicrosoftLogin::new(),
            refreshing: HashSet::new(),
        };
        let accounts_group = model.accounts.widget();
        let widgets = view_output!();
        model.reload();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            AccountMsg::ConfigChanged => self.reload(),
            AccountMsg::AddOffline => show_add_offline(&sender),
            AccountMsg::SaveOffline(username) => {
                let name = {
                    let config = self.config.read();
                    unique_account_name(&config.accounts, &username)
                };
                self.update_config(move |config| {
                    config.add_account(&name, AccountConfig::Offline { username })
                });
                self.reload();
            }
            AccountMsg::LoginMicrosoft => self.start_microsoft_login(LoginPurpose::Add, &sender),
            AccountMsg::Login(message) => self.handle_login(message, &sender),
            AccountMsg::MicrosoftCredentialSaved {
                key,
                username,
                uuid,
                replacing,
                error,
            } => {
                if let Some(error) = error {
                    self.toast(&format!("保存 Microsoft 登录凭据失败：{error}"));
                    return;
                }
                let name = username.clone();
                if replacing {
                    self.update_config(move |config| {
                        let Some(AccountConfig::Microsoft {
                            username: saved_name,
                            uuid: saved_uuid,
                        }) = config.accounts.get_mut(&key)
                        else {
                            return Err(anyhow::anyhow!("账户「{key}」已不存在"));
                        };
                        *saved_name = username;
                        *saved_uuid = uuid;
                        Ok(())
                    });
                    self.reload();
                    self.toast(&format!("已重新登录 Microsoft 账户：{name}"));
                } else {
                    self.update_config(move |config| {
                        config.add_account(&key, AccountConfig::Microsoft { username, uuid })
                    });
                    self.reload();
                    self.toast(&format!("已添加 Microsoft 账户：{name}"));
                }
            }
            AccountMsg::Remove(key) => {
                let account = self.config.read().accounts.get(&key).cloned();
                let Some(account) = account else {
                    return;
                };
                confirm_remove(&key, account_username(&account), &sender);
            }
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
            AccountMsg::RefreshAccount(key) => self.start_account_refresh(key, &sender),
            AccountMsg::RefreshAccountDone { key, result } => {
                self.finish_account_refresh(&key, result, &sender)
            }
            AccountMsg::RemoveConfirmed(key) => {
                let account = self.config.read().accounts.get(&key).cloned();
                let Some(account) = account else {
                    return;
                };
                self.update_config(|config| config.remove_account(&key));
                self.reload();
                if matches!(account, AccountConfig::Microsoft { .. }) {
                    let sender = sender.clone();
                    relm4::spawn(async move {
                        if let Err(err) = KeyringTokenStore::new(key).delete().await {
                            sender.input(AccountMsg::KeyringCleanupFailed(format!("{err:#}")));
                        }
                    });
                }
            }
            AccountMsg::KeyringCleanupFailed(err) => {
                self.toast(&format!("已删除账户，但清理系统钥匙串凭据失败：{err}"));
            }
        }
    }
}

impl AccountPage {
    /// 按共享配置重建行；操作按钮固定在最后。
    fn reload(&mut self) {
        let (accounts, default): (Vec<(String, AccountConfig)>, Option<String>) = {
            let config = self.config.read();
            let accounts = config
                .accounts
                .iter()
                .map(|(name, account)| (name.clone(), account.clone()))
                .collect();
            (accounts, config.launch.account.clone())
        };

        let refreshing = self.refreshing.clone();
        let group = self.accounts.widget().clone();
        {
            let mut guard = self.accounts.guard();
            guard.clear();
            group.remove(&self.actions_row);
            for (name, account) in accounts {
                let is_default = default.as_deref() == Some(name.as_str());
                let is_refreshing = refreshing.contains(&name);
                guard.push_back((name, account, is_default, is_refreshing));
            }
        }
        group.add(&self.actions_row);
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
        self.login_button.set_sensitive(false);
        self.login.start(
            &self.shell,
            purpose,
            sender.input_sender().clone(),
            AccountMsg::Login,
        );
    }

    fn handle_login(&mut self, message: LoginMsg, sender: &ComponentSender<Self>) {
        match message {
            LoginMsg::Prompt { generation, prompt } => self.login.prompt(generation, &prompt),
            LoginMsg::Done { generation, result } => {
                let Some((purpose, result)) = self.login.finish(generation, result) else {
                    return;
                };
                self.login_button.set_sensitive(true);
                match result {
                    Ok(login) => self.save_microsoft_login(login, purpose, sender),
                    Err(err) => self.toast(&format!("Microsoft 登录失败：{err}")),
                }
            }
            LoginMsg::Closed { generation } => {
                if self.login.closed(generation) {
                    self.login_button.set_sensitive(true);
                }
            }
        }
    }

    /// 登录成功后先把凭据写进钥匙串，确认成功再写配置，避免留下指向空凭据的账户。
    fn save_microsoft_login(
        &self,
        login: DeviceCodeLogin,
        purpose: LoginPurpose,
        sender: &ComponentSender<Self>,
    ) {
        let replacing = matches!(purpose, LoginPurpose::Relogin(_));
        let key = match purpose {
            LoginPurpose::Relogin(key) => key,
            LoginPurpose::Add => {
                let config = self.config.read();
                unique_account_name(&config.accounts, &login.account.username)
            }
        };
        let username = login.account.username.clone();
        let uuid = login.account.uuid.clone();
        let credential = login.credential;

        let sender = sender.clone();
        relm4::spawn(async move {
            let error = KeyringTokenStore::new(&key)
                .save(&credential)
                .await
                .err()
                .map(|err| format!("{err:#}"));
            let _ = sender
                .input_sender()
                .send(AccountMsg::MicrosoftCredentialSaved {
                    key,
                    username,
                    uuid,
                    replacing,
                    error,
                });
        });
    }

    /// 强制完整刷新一个微软账户：忽略会话缓存，成功后用最新档案更新配置里的名字与 uuid。
    fn start_account_refresh(&mut self, key: String, sender: &ComponentSender<Self>) {
        if self.refreshing.contains(&key) {
            return;
        }
        let account = self.config.read().accounts.get(&key).cloned();
        let Some(account @ AccountConfig::Microsoft { .. }) = account else {
            return;
        };

        self.refreshing.insert(key.clone());
        self.set_row_refreshing(&key, true);

        let source = account.source(&key);
        let sender = sender.clone();
        relm4::spawn(async move {
            let result = source.force_refresh().await.map_err(|err| {
                if requires_login(&err) {
                    RefreshError::LoginRequired
                } else {
                    RefreshError::Other(format!("{err:#}"))
                }
            });
            let _ = sender
                .input_sender()
                .send(AccountMsg::RefreshAccountDone { key, result });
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
        let account = self.config.read().accounts.get(key).cloned();
        let Some(account) = account else {
            return;
        };

        match result {
            Ok(account) => {
                let display_name = account.username.clone();
                let username = account.username;
                let uuid = account.uuid;
                let key = key.to_string();
                self.update_config(move |config| {
                    let Some(AccountConfig::Microsoft {
                        username: saved_name,
                        uuid: saved_uuid,
                    }) = config.accounts.get_mut(&key)
                    else {
                        return Err(anyhow::anyhow!("账户「{key}」已不存在"));
                    };
                    *saved_name = username;
                    *saved_uuid = uuid;
                    Ok(())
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
            guard.iter().position(|row| row.key == key)
        };
        if let Some(index) = index {
            self.accounts
                .send(index, AccountRowMsg::SetRefreshing(refreshing));
        }
    }
}

/// 一个账户行：左侧账户头像，标题是玩家名，下方小字是账户类型。
/// 行尾是刷新（仅微软账户）、设为默认和删除按钮。
pub(super) struct AccountRow {
    key: String,
    username: String,
    type_label: &'static str,
    avatar: AccountAvatar,
    is_default: bool,
    is_microsoft: bool,
    refreshing: bool,
}

/// 账户行的内部消息。
#[derive(Debug)]
pub(super) enum AccountRowMsg {
    /// 账户头像加载完成。
    AvatarLoaded(Option<gdk::Texture>),
    /// 强制刷新开始或结束。
    SetRefreshing(bool),
}

/// 账户行发出的动作；带配置键，列表顺序变化也不会指错。
#[derive(Debug)]
pub(super) enum AccountRowOut {
    SetDefault(String),
    Refresh(String),
    Remove(String),
}

#[relm4::factory(pub(super))]
impl FactoryComponent for AccountRow {
    type Init = (String, AccountConfig, bool, bool);
    type Input = AccountRowMsg;
    type Output = AccountRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            // 账户名由用户输入，不能按 Pango 标记解析。
            set_use_markup: false,
            set_title: &self.username,
            set_subtitle: self.type_label,
            set_subtitle_lines: 1,
            set_subtitle_selectable: false,
            set_activatable: false,

            add_prefix = self.avatar.widget(),

            #[name(refresh_button)]
            add_suffix = &gtk::Button {
                #[watch]
                set_visible: self.is_microsoft,
                #[watch]
                set_sensitive: !self.refreshing,
                #[watch]
                set_tooltip_text: Some(if self.refreshing { "正在刷新…" } else { "刷新账户信息" }),
                set_icon_name: "view-refresh-symbolic",
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
            },

            #[name(default_button)]
            add_suffix = &gtk::Button {
                #[watch]
                set_icon_name: if self.is_default { "starred-symbolic" } else { "non-starred-symbolic" },
                #[watch]
                set_tooltip_text: Some(if self.is_default { "默认账户" } else { "设为默认" }),
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
            },

            #[name(remove_button)]
            add_suffix = &gtk::Button {
                set_icon_name: "user-trash-symbolic",
                set_tooltip_text: Some("删除"),
                add_css_class: "flat",
                add_css_class: "error",
                set_valign: gtk::Align::Center,
            },
        }
    }

    fn init_model(
        (key, account, is_default, refreshing): Self::Init,
        _index: &DynamicIndex,
        sender: FactorySender<Self>,
    ) -> Self {
        let username = account_username(&account).to_string();
        let is_microsoft = matches!(account, AccountConfig::Microsoft { .. });
        let avatar = AccountAvatar::new(40);
        start_account_avatar(
            &account,
            &avatar,
            sender.input_sender().clone(),
            AccountRowMsg::AvatarLoaded,
        );
        Self {
            key,
            avatar,
            username,
            type_label: account_type_label(&account),
            is_default,
            is_microsoft,
            refreshing,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();

        widgets.refresh_button.connect_clicked({
            let sender = sender.clone();
            let key = self.key.clone();
            move |_| {
                let _ = sender.output(AccountRowOut::Refresh(key.clone()));
            }
        });
        widgets.default_button.connect_clicked({
            let sender = sender.clone();
            let key = self.key.clone();
            move |_| {
                let _ = sender.output(AccountRowOut::SetDefault(key.clone()));
            }
        });
        widgets.remove_button.connect_clicked({
            let key = self.key.clone();
            move |_| {
                let _ = sender.output(AccountRowOut::Remove(key.clone()));
            }
        });

        widgets
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            AccountRowMsg::AvatarLoaded(texture) => self.avatar.show_loaded(texture),
            AccountRowMsg::SetRefreshing(refreshing) => self.refreshing = refreshing,
        }
    }
}

/// 添加离线账户的对话框；只收集玩家名，内部键由页面按重名规则生成。
fn show_add_offline(sender: &ComponentSender<AccountPage>) {
    let title = "添加离线账户";
    let dialog = adw::Dialog::new();
    dialog.set_title(title);
    dialog.set_content_width(360);
    dialog.set_content_height(220);

    relm4::view! {
        toolbar = adw::ToolbarView {
            add_top_bar = &adw::HeaderBar {
                set_show_start_title_buttons: false,
                set_show_end_title_buttons: false,
                set_title_widget: Some(&adw::WindowTitle::new(title, "")),

                pack_start = &gtk::Button::with_label("取消") {
                    connect_clicked[dialog] => move |_| {
                        dialog.close();
                    },
                },

                pack_end: add_button = &gtk::Button::with_label("添加") {
                    add_css_class: "suggested-action",
                },
            },

            #[wrap(Some)]
            set_content = &adw::PreferencesPage {
                add = &adw::PreferencesGroup {
                    add: name_row = &adw::EntryRow {
                        set_title: "玩家名",
                    },
                },
            },
        }
    }

    dialog.set_child(Some(&toolbar));

    let submit = {
        let dialog = dialog.clone();
        let name_row = name_row.clone();
        let sender = sender.clone();
        Rc::new(move || {
            let username = name_row.text().trim().to_string();
            if username.is_empty() {
                return;
            }
            dialog.close();
            sender.input(AccountMsg::SaveOffline(username));
        })
    };

    name_row.connect_changed({
        let name_row = name_row.clone();
        let add_button = add_button.clone();
        move |_| add_button.set_sensitive(!name_row.text().trim().is_empty())
    });
    add_button.connect_clicked({
        let submit = Rc::clone(&submit);
        move |_| submit()
    });
    name_row.connect_apply({
        let submit = Rc::clone(&submit);
        move |_| submit()
    });
    add_button.set_sensitive(false);

    let parent = relm4::main_adw_application().active_window();
    dialog.present(parent.as_ref());
}

/// 删除前的确认框；微软账户会说明凭据也会一起清理。
fn confirm_remove(key: &str, username: &str, sender: &ComponentSender<AccountPage>) {
    let title = format!("删除账户「{username}」？");
    let dialog = adw::AlertDialog::new(Some(&title), None);
    dialog.add_response("cancel", "取消");
    dialog.add_response("delete", "删除");
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let sender = sender.clone();
    let key = key.to_string();
    dialog.connect_response(None, move |_, response| {
        if response == "delete" {
            sender.input(AccountMsg::RemoveConfirmed(key.clone()));
        }
    });

    let parent = relm4::main_adw_application().active_window();
    dialog.present(parent.as_ref());
}
