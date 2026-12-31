//! 账户列表里的账户行与末尾的添加账户操作行。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::prelude::*;

use crate::pages::settings::common::{account_type_label, account_username, drag_list};
use crate::widgets::account_avatar::{cache_avatar, fetch_avatar_pixels, initial_avatar};
use dmcl_config::AccountConfig;

/// 账户行的初始化参数。
pub(super) struct AccountRowInit {
    pub(super) key: String,
    pub(super) account: AccountConfig,
    pub(super) is_default: bool,
    pub(super) refreshing: bool,
}

/// 一个账户行：左侧账户头像，标题是玩家名，下方小字是账户类型；行尾是操作按钮。
pub(super) struct AccountRow {
    key: String,
    username: String,
    type_label: &'static str,
    is_microsoft: bool,
    avatar: Option<gdk::Texture>,
    is_default: bool,
    refreshing: bool,
}

impl AccountRow {
    pub(super) fn key(&self) -> &str {
        &self.key
    }
}

#[derive(Debug)]
pub(super) enum AccountRowMsg {
    LoadAvatar(String),
    SetRefreshing(bool),
    SetDefault,
    Refresh,
    Remove,
    Move(drag_list::DragMove),
}

#[derive(Debug)]
pub(super) enum AccountRowCmd {
    AvatarLoaded {
        uuid: String,
        pixels: Option<crate::widgets::account_avatar::FacePixels>,
    },
}

#[derive(Debug)]
pub(super) enum AccountRowOut {
    SetDefault(String),
    Refresh(String),
    Remove(String),
    Move(drag_list::DragMove),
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
            set_title: &self.username,
            #[watch]
            set_subtitle: self.type_label,
            set_subtitle_lines: 1,
            set_subtitle_selectable: false,
            set_activatable: false,

            #[name(prefix)]
            add_prefix = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 12,
                set_valign: gtk::Align::Center,

                #[name(drag_handle)]
                append = &gtk::Image {},

                #[name(avatar_image)]
                append = &gtk::Image {
                    set_pixel_size: 40,
                    #[watch]
                    set_paintable: self.avatar.as_ref(),
                },
            },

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
                connect_clicked[sender] => move |_| {
                    sender.input(AccountRowMsg::Refresh);
                },
            },

            add_suffix = &gtk::Button {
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
                set_icon_name: "user-trash-symbolic",
                set_tooltip_text: Some("删除"),
                add_css_class: "flat",
                add_css_class: "error",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(AccountRowMsg::Remove);
                },
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, sender: FactorySender<Self>) -> Self {
        let username = account_username(&init.account).to_string();
        let type_label = account_type_label(&init.account);
        let is_microsoft = matches!(&init.account, AccountConfig::Microsoft { .. });
        let initial = initial_avatar(&init.account);
        if let Some(uuid) = initial.load_uuid {
            sender.input(AccountRowMsg::LoadAvatar(uuid));
        }
        Self {
            key: init.key,
            username,
            type_label,
            is_microsoft,
            avatar: Some(initial.texture),
            is_default: init.is_default,
            refreshing: init.refreshing,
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
        let input = sender.input_sender().clone();
        drag_list::attach(
            root.upcast_ref(),
            &widgets.drag_handle,
            self.key.clone(),
            move |mv| {
                let _ = input.send(AccountRowMsg::Move(mv));
            },
        );
        if self.avatar.is_none() {
            widgets.prefix.remove(&widgets.avatar_image);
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
            AccountRowMsg::SetDefault => {
                let _ = sender.output(AccountRowOut::SetDefault(self.key.clone()));
            }
            AccountRowMsg::Refresh => {
                let _ = sender.output(AccountRowOut::Refresh(self.key.clone()));
            }
            AccountRowMsg::Remove => {
                let _ = sender.output(AccountRowOut::Remove(self.key.clone()));
            }
            AccountRowMsg::Move(mv) => {
                let _ = sender.output(AccountRowOut::Move(mv));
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
                    self.avatar = Some(texture);
                }
            }
        }
    }
}
