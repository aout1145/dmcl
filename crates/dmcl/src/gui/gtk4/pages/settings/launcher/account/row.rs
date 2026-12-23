//! 账户列表里的账户行与末尾的添加账户操作行。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::prelude::*;

use crate::config::AccountConfig;
use crate::gui::gtk4::pages::settings::common::{account_type_label, account_username};
use crate::gui::gtk4::widgets::account_avatar::{
    cache_avatar, fetch_avatar_pixels, initial_avatar,
};

/// 账户行的初始化参数：账户条目或末尾的添加账户操作行。
pub(super) enum AccountRowInit {
    Account {
        key: String,
        account: AccountConfig,
        is_default: bool,
        refreshing: bool,
    },
    Actions {
        login_active: bool,
    },
}

enum AccountRowKind {
    Account {
        key: String,
        username: String,
        type_label: &'static str,
        is_microsoft: bool,
        avatar: Option<gdk::Texture>,
    },
    Actions {
        login_active: bool,
    },
}

/// 一个账户行：左侧账户头像，标题是玩家名，下方小字是账户类型；行尾是操作按钮。
/// 末尾的「添加账户」行复用同一个行组件。
pub(super) struct AccountRow {
    kind: AccountRowKind,
    is_default: bool,
    refreshing: bool,
}

impl AccountRow {
    pub(super) fn is_actions(&self) -> bool {
        matches!(self.kind, AccountRowKind::Actions { .. })
    }

    fn title(&self) -> &str {
        match &self.kind {
            AccountRowKind::Account { username, .. } => username,
            AccountRowKind::Actions { .. } => "添加账户",
        }
    }

    fn subtitle(&self) -> &'static str {
        match &self.kind {
            AccountRowKind::Account { type_label, .. } => type_label,
            AccountRowKind::Actions { .. } => "",
        }
    }

    pub(super) fn key(&self) -> Option<&str> {
        match &self.kind {
            AccountRowKind::Account { key, .. } => Some(key),
            AccountRowKind::Actions { .. } => None,
        }
    }

    fn avatar(&self) -> Option<&gdk::Texture> {
        match &self.kind {
            AccountRowKind::Account { avatar, .. } => avatar.as_ref(),
            AccountRowKind::Actions { .. } => None,
        }
    }

    fn is_microsoft_row(&self) -> bool {
        matches!(
            self.kind,
            AccountRowKind::Account {
                is_microsoft: true,
                ..
            }
        )
    }

    fn login_active(&self) -> bool {
        matches!(self.kind, AccountRowKind::Actions { login_active: true })
    }
}

#[derive(Debug)]
pub(super) enum AccountRowMsg {
    LoadAvatar(String),
    SetRefreshing(bool),
    SetLoginActive(bool),
    AddOffline,
    LoginMicrosoft,
    SetDefault,
    Refresh,
    Remove,
}

#[derive(Debug)]
pub(super) enum AccountRowCmd {
    AvatarLoaded {
        uuid: String,
        pixels: Option<crate::gui::gtk4::widgets::account_avatar::FacePixels>,
    },
}

#[derive(Debug)]
pub(super) enum AccountRowOut {
    AddOffline,
    LoginMicrosoft,
    SetDefault(String),
    Refresh(String),
    Remove(String),
}

#[relm4::factory(pub(super))]
impl FactoryComponent for AccountRow {
    type Init = AccountRowInit;
    type Input = AccountRowMsg;
    type Output = AccountRowOut;
    type CommandOutput = AccountRowCmd;
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            // 账户名由用户输入，不能按 Pango 标记解析。
            set_use_markup: false,
            #[watch]
            set_title: self.title(),
            #[watch]
            set_subtitle: self.subtitle(),
            set_subtitle_lines: 1,
            set_subtitle_selectable: false,
            set_activatable: false,

            #[name(avatar_image)]
            add_prefix = &gtk::Image {
                set_pixel_size: 40,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,
                #[watch]
                set_paintable: self.avatar(),
            },

            add_suffix = &gtk::Button {
                #[watch]
                set_visible: self.is_microsoft_row(),
                #[watch]
                set_sensitive: !self.refreshing,
                #[watch]
                set_tooltip_text: Some(if self.refreshing { "正在刷新…" } else { "刷新账户信息" }),
                set_icon_name: "view-refresh-symbolic",
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(AccountRowMsg::Refresh);
                },
            },

            add_suffix = &gtk::Button {
                #[watch]
                set_visible: !self.is_actions(),
                #[watch]
                set_icon_name: if self.is_default { "starred-symbolic" } else { "non-starred-symbolic" },
                #[watch]
                set_tooltip_text: Some(if self.is_default { "默认账户" } else { "设为默认" }),
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(AccountRowMsg::SetDefault);
                },
            },

            add_suffix = &gtk::Button {
                #[watch]
                set_visible: !self.is_actions(),
                set_icon_name: "user-trash-symbolic",
                set_tooltip_text: Some("删除"),
                add_css_class: "flat",
                add_css_class: "error",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(AccountRowMsg::Remove);
                },
            },

            add_suffix = &gtk::Box {
                #[watch]
                set_visible: self.is_actions(),
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 6,
                set_valign: gtk::Align::Center,

                append = &gtk::Button::with_label("添加离线账户") {
                    add_css_class: "flat",
                    connect_clicked[sender] => move |_| {
                        sender.input(AccountRowMsg::AddOffline);
                    },
                },

                append = &gtk::Button::with_label("登录微软账户") {
                    add_css_class: "flat",
                    #[watch]
                    set_sensitive: !self.login_active(),
                    connect_clicked[sender] => move |_| {
                        sender.input(AccountRowMsg::LoginMicrosoft);
                    },
                },
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, sender: FactorySender<Self>) -> Self {
        match init {
            AccountRowInit::Account {
                key,
                account,
                is_default,
                refreshing,
            } => {
                let username = account_username(&account).to_string();
                let type_label = account_type_label(&account);
                let is_microsoft = matches!(&account, AccountConfig::Microsoft { .. });
                let initial = initial_avatar(&account);
                if let Some(uuid) = initial.load_uuid {
                    sender.input(AccountRowMsg::LoadAvatar(uuid));
                }
                let avatar = Some(initial.texture);
                Self {
                    kind: AccountRowKind::Account {
                        key,
                        username,
                        type_label,
                        is_microsoft,
                        avatar,
                    },
                    is_default,
                    refreshing,
                }
            }
            AccountRowInit::Actions { login_active } => Self {
                kind: AccountRowKind::Actions { login_active },
                is_default: false,
                refreshing: false,
            },
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();
        if self.avatar().is_none() {
            root.remove(&widgets.avatar_image);
        }
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            AccountRowMsg::LoadAvatar(uuid) => {
                sender.oneshot_command(async move {
                    let pixels = fetch_avatar_pixels(uuid.clone()).await;
                    AccountRowCmd::AvatarLoaded { uuid, pixels }
                });
            }
            AccountRowMsg::SetRefreshing(refreshing) => self.refreshing = refreshing,
            AccountRowMsg::SetLoginActive(active) => {
                if let AccountRowKind::Actions { login_active } = &mut self.kind {
                    *login_active = active;
                }
            }
            AccountRowMsg::AddOffline => {
                let _ = sender.output(AccountRowOut::AddOffline);
            }
            AccountRowMsg::LoginMicrosoft => {
                let _ = sender.output(AccountRowOut::LoginMicrosoft);
            }
            AccountRowMsg::SetDefault => {
                if let Some(key) = self.key().map(str::to_string) {
                    let _ = sender.output(AccountRowOut::SetDefault(key));
                }
            }
            AccountRowMsg::Refresh => {
                if let Some(key) = self.key().map(str::to_string) {
                    let _ = sender.output(AccountRowOut::Refresh(key));
                }
            }
            AccountRowMsg::Remove => {
                if let Some(key) = self.key().map(str::to_string) {
                    let _ = sender.output(AccountRowOut::Remove(key));
                }
            }
        }
    }
    fn update_cmd(&mut self, message: AccountRowCmd, _sender: FactorySender<Self>) {
        match message {
            AccountRowCmd::AvatarLoaded { uuid, pixels } => {
                if let Some(pixels) = pixels
                    && let Some(texture) = pixels.into_texture()
                {
                    cache_avatar(&uuid, &texture);
                    if let AccountRowKind::Account { avatar, .. } = &mut self.kind {
                        *avatar = Some(texture);
                    }
                }
            }
        }
    }
}
