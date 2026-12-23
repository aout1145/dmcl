//! 内容管理页标题右侧的操作区：安装、检查更新、刷新状态与打开目录。

use dmcl_content::ContentType;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use super::ContentAccess;
use crate::gui::gtk4::pages::download::content::{content_icon_name, content_install_label};

/// 页面根据自身状态计算后下发的操作区展示状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HeaderView {
    install_enabled: bool,
    install_tooltip: &'static str,
    upgrade_enabled: bool,
    upgrade_tooltip: &'static str,
    refresh_visible: bool,
}

impl HeaderView {
    pub(super) fn new(
        access: ContentAccess,
        loading: bool,
        has_items: bool,
        has_checks: bool,
        global_blocked: bool,
    ) -> Self {
        let can_install = access.can_install();
        let can_upgrade = access.can_upgrade();
        Self {
            install_enabled: can_install,
            install_tooltip: if can_install {
                content_install_label(access.kind)
            } else {
                access.install_blocked_text()
            },
            upgrade_enabled: can_upgrade && !global_blocked && !has_checks,
            upgrade_tooltip: if can_upgrade {
                "检查所有内容的更新"
            } else {
                access.upgrade_blocked_text()
            },
            refresh_visible: loading && has_items,
        }
    }
}

pub(super) struct ContentHeaderInit {
    pub(super) kind: ContentType,
    pub(super) view: HeaderView,
}

#[derive(Debug)]
pub(super) enum ContentHeaderMsg {
    Sync(HeaderView),
}

#[derive(Debug)]
pub(crate) enum ContentHeaderOut {
    Download,
    UpgradeAll,
    OpenFolder,
}

pub(super) struct ContentHeader {
    kind: ContentType,
    view: HeaderView,
}

#[relm4::component(pub(super))]
impl SimpleComponent for ContentHeader {
    type Init = ContentHeaderInit;
    type Input = ContentHeaderMsg;
    type Output = ContentHeaderOut;

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Horizontal,
            set_spacing: 4,

            gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 6,
                set_valign: gtk::Align::Center,
                #[watch]
                set_visible: model.view.refresh_visible,

                adw::Spinner {
                    set_valign: gtk::Align::Center,
                },

                gtk::Label {
                    set_label: "正在刷新…",
                    add_css_class: "dim-label",
                    add_css_class: "caption",
                },
            },

            gtk::Button {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                #[watch]
                set_sensitive: model.view.install_enabled,
                #[watch]
                set_tooltip_text: Some(model.view.install_tooltip),
                connect_clicked[sender] => move |_| {
                    let _ = sender.output(ContentHeaderOut::Download);
                },

                #[wrap(Some)]
                set_child = &adw::ButtonContent {
                    set_icon_name: content_icon_name(model.kind),
                    set_label: content_install_label(model.kind),
                },
            },

            gtk::Button {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                #[watch]
                set_sensitive: model.view.upgrade_enabled,
                #[watch]
                set_tooltip_text: Some(model.view.upgrade_tooltip),
                connect_clicked[sender] => move |_| {
                    let _ = sender.output(ContentHeaderOut::UpgradeAll);
                },

                #[wrap(Some)]
                set_child = &adw::ButtonContent {
                    set_icon_name: "software-update-available-symbolic",
                    set_label: "检查更新",
                },
            },

            gtk::Button {
                set_icon_name: "folder-open-symbolic",
                set_tooltip_text: Some("打开文件夹"),
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    let _ = sender.output(ContentHeaderOut::OpenFolder);
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let model = Self {
            kind: init.kind,
            view: init.view,
        };
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            ContentHeaderMsg::Sync(view) => {
                if self.view != view {
                    self.view = view;
                }
            }
        }
    }
}
