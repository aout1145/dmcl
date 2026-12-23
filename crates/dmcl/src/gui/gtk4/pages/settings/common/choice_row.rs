//! 展开式选择行里的一项。
//!
//! 账户、Java 和窗口大小等选择器都用 `AdwExpanderRow`：收起时显示当前值，展开后列出全部
//! 选项。每一项是一行 `AdwActionRow`：主标题、下方小字和右侧信息都由调用方给出，
//! 最右侧用对勾表示当前选择。账户项可以在行首带账户头像。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::factory::FactoryView;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::prelude::*;

use crate::config::AccountConfig;
use crate::gui::gtk4::widgets::account_avatar::{
    cache_avatar, fetch_avatar_pixels, initial_avatar,
};

use super::collapse_expander;

/// 一行可选项。
pub(crate) struct ChoiceRow {
    index: u32,
    title: String,
    subtitle: String,
    detail: String,
    /// 行首账户头像的当前图像；`None` 表示不显示头像。
    avatar: Option<gdk::Paintable>,
    selected: bool,
}

/// 新建一行可选项。
pub(crate) struct ChoiceRowInit {
    pub index: u32,
    pub title: String,
    pub subtitle: String,
    /// 右侧小字，例如 Java 的供应商与架构。
    pub detail: String,
    /// 行首账户头像所属的账户；`None` 表示不显示头像。
    pub avatar: Option<AccountConfig>,
    pub selected: bool,
}

/// 选择行的内部消息。
#[derive(Debug)]
pub(crate) enum ChoiceRowMsg {
    /// 当前项是否是选中项。
    SetSelected(bool),
    /// 探测结果更新后改写文字。
    SetInfo {
        title: String,
        subtitle: String,
        detail: String,
    },
    /// 开始后台加载微软账户头像。
    LoadAvatar(String),
}

#[derive(Debug)]
pub(crate) enum ChoiceRowCmd {
    AvatarLoaded {
        uuid: String,
        pixels: Option<crate::gui::gtk4::widgets::account_avatar::FacePixels>,
    },
}

/// 选择行发出的动作。
#[derive(Debug)]
pub(crate) enum ChoiceRowOut {
    /// 用户选中了下标为 `index` 的项。
    Selected(u32),
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for ChoiceRow {
    type ParentWidget = adw::ExpanderRow;
    type Init = ChoiceRowInit;
    type Input = ChoiceRowMsg;
    type Output = ChoiceRowOut;
    type CommandOutput = ChoiceRowCmd;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            // 账户名、Java 名和路径都是纯文本，不能按 Pango 标记解析。
            set_use_markup: false,
            #[watch]
            set_title: &self.title,
            #[watch]
            set_subtitle: &self.subtitle,
            set_subtitle_lines: 1,
            set_subtitle_selectable: false,
            set_activatable: true,

            #[name(avatar_image)]
            add_prefix = &gtk::Image {
                set_pixel_size: 32,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,
                #[watch]
                set_paintable: self.avatar.as_ref(),
            },

            add_suffix = &gtk::Label {
                #[watch]
                set_label: &self.detail,
                #[watch]
                set_visible: !self.detail.is_empty(),
                add_css_class: "dim-label",
                add_css_class: "caption",
                set_valign: gtk::Align::Center,
            },

            add_suffix = &gtk::Image {
                set_icon_name: Some("object-select-symbolic"),
                #[watch]
                set_visible: self.selected,
                add_css_class: "accent",
                set_valign: gtk::Align::Center,
            },

            connect_activated[sender] => move |row| {
                collapse_expander(row);
                let _ = sender.output(ChoiceRowOut::Selected(index));
            },
        }
    }

    fn init_model(init: Self::Init, _index: &Self::Index, sender: FactorySender<Self>) -> Self {
        let ChoiceRowInit {
            index,
            title,
            subtitle,
            detail,
            avatar,
            selected,
        } = init;
        let avatar = avatar.map(|account| {
            let initial = initial_avatar(&account);
            if let Some(uuid) = initial.load_uuid {
                sender.input(ChoiceRowMsg::LoadAvatar(uuid));
            }
            initial.texture.upcast()
        });
        Self {
            index,
            title,
            subtitle,
            detail,
            avatar,
            selected,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &Self::Index,
        root: Self::Root,
        _returned_widget: &<Self::ParentWidget as FactoryView>::ReturnedWidget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let index = self.index;
        let widgets = view_output!();
        // 只有账户行有头像。`AdwActionRow` 会给任何前缀留出缩进，没有头像时干脆不挂
        // 前缀，免得整行比「使用全局配置」行更靠右。
        if self.avatar.is_none() {
            root.remove(&widgets.avatar_image);
        }
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            ChoiceRowMsg::SetSelected(selected) => self.selected = selected,
            ChoiceRowMsg::SetInfo {
                title,
                subtitle,
                detail,
            } => {
                self.title = title;
                self.subtitle = subtitle;
                self.detail = detail;
            }
            ChoiceRowMsg::LoadAvatar(uuid) => {
                sender.oneshot_command(async move {
                    let pixels = fetch_avatar_pixels(uuid.clone()).await;
                    ChoiceRowCmd::AvatarLoaded { uuid, pixels }
                });
            }
        }
    }

    fn update_cmd(&mut self, message: ChoiceRowCmd, _sender: FactorySender<Self>) {
        match message {
            ChoiceRowCmd::AvatarLoaded { uuid, pixels } => {
                if let Some(pixels) = pixels
                    && let Some(texture) = pixels.into_texture()
                {
                    cache_avatar(&uuid, &texture);
                    self.avatar = Some(texture.upcast());
                }
            }
        }
    }
}
