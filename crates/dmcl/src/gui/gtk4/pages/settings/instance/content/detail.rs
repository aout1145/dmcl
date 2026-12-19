//! 本地内容详情对话框：展示图标、名称、版本、描述与各平台项目页链接，并提供升级入口。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_mirror::Source;

use super::PlatformLink;
use crate::gui::gtk4::widgets::online_icon::{
    IconCache, OnlineIcon, decode_texture, spawn_icon_load,
};
use crate::gui::gtk4::{DIALOG_HORIZONTAL_PADDING, DIALOG_VERTICAL_PADDING};

pub(crate) struct ContentDetailInit {
    pub(crate) window: gtk::Window,
    pub(crate) title: String,
    pub(crate) version: Option<String>,
    pub(crate) description: String,
    pub(crate) filename: String,
    pub(crate) disabled: bool,
    pub(crate) icon: Option<Vec<u8>>,
    pub(crate) icon_url: Option<String>,
    pub(crate) icon_name: &'static str,
    pub(crate) links: Vec<PlatformLink>,
    pub(crate) upgrade_enabled: bool,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
}

#[derive(Debug)]
pub(crate) enum ContentDetailOut {
    Upgrade,
    Closed,
}

#[derive(Debug)]
pub(crate) enum ContentDetailMsg {
    Upgrade,
    Closed,
    Icon(Option<gtk::gdk::Texture>),
    SetUpgradeEnabled(bool),
    /// 后台检查到可用更新，参数为「旧版本 → 新版本」。
    UpdateFound(String),
}

pub(crate) struct ContentDetailDialog {
    dialog_title: String,
    title: String,
    version: Option<String>,
    description: String,
    filename_text: String,
    disabled: bool,
    upgrade_text: Option<String>,
    upgrade_enabled: bool,
    icon: OnlineIcon,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for ContentDetailDialog {
    type Init = ContentDetailInit;
    type Input = ContentDetailMsg;
    type Output = ContentDetailOut;

    view! {
        adw::Dialog {
            set_title: &model.dialog_title,
            set_content_width: 520,
            set_content_height: 480,
            connect_closed[sender] => move |_| {
                sender.input(ContentDetailMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_vexpand: true,

                    gtk::ScrolledWindow {
                        set_vexpand: true,
                        set_hscrollbar_policy: gtk::PolicyType::Never,

                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 18,
                            set_margin_top: DIALOG_VERTICAL_PADDING,
                            set_margin_bottom: DIALOG_VERTICAL_PADDING,
                            set_margin_start: DIALOG_HORIZONTAL_PADDING,
                            set_margin_end: DIALOG_HORIZONTAL_PADDING,

                            gtk::Box {
                                set_orientation: gtk::Orientation::Horizontal,
                                set_spacing: 16,

                                #[local_ref]
                                icon_widget -> gtk::Box {
                                    set_valign: gtk::Align::Start,
                                    set_margin_top: 8,
                                },

                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    set_spacing: 4,
                                    set_hexpand: true,
                                    set_valign: gtk::Align::Start,

                                    gtk::Box {
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 8,

                                        gtk::Label {
                                            set_xalign: 0.0,
                                            set_wrap: false,
                                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                                            set_tooltip_text: Some(&model.title),
                                            set_valign: gtk::Align::Baseline,
                                            add_css_class: "title-1",
                                            set_use_markup: false,
                                            set_label: &model.title,
                                        },

                                        gtk::Label {
                                            set_valign: gtk::Align::Baseline,
                                            add_css_class: "dim-label",
                                            set_use_markup: false,
                                            #[watch]
                                            set_visible: model.version.is_some(),
                                            #[watch]
                                            set_label: model.version.as_deref().unwrap_or_default(),
                                        },

                                        gtk::Label {
                                            set_label: "已禁用",
                                            add_css_class: "dmcl-content-badge",
                                            add_css_class: "dim-label",
                                            set_valign: gtk::Align::Center,
                                            #[watch]
                                            set_visible: model.disabled,
                                        },
                                    },

                                    gtk::Label {
                                        set_xalign: 0.0,
                                        set_wrap: true,
                                        set_use_markup: false,
                                        set_label: &model.description,
                                        #[watch]
                                        set_visible: !model.description.is_empty(),
                                    },

                                    gtk::Label {
                                        set_xalign: 0.0,
                                        add_css_class: "caption",
                                        add_css_class: "dim-label",
                                        set_use_markup: false,
                                        set_label: &model.filename_text,
                                        #[watch]
                                        set_visible: !model.filename_text.is_empty(),
                                    },
                                },
                            },

                            adw::PreferencesGroup {
                                #[watch]
                                set_visible: model.upgrade_text.is_some(),

                                adw::ActionRow {
                                    set_title: "可以升级",
                                    #[watch]
                                    set_subtitle: model.upgrade_text.as_deref().unwrap_or_default(),
                                    set_activatable: true,
                                    #[watch]
                                    set_sensitive: model.upgrade_enabled,
                                    connect_activated[sender] => move |_| {
                                        sender.input(ContentDetailMsg::Upgrade);
                                    },
                                    add_suffix = &gtk::Button {
                                        add_css_class: "suggested-action",
                                        set_label: "升级",
                                        set_valign: gtk::Align::Center,
                                        #[watch]
                                        set_sensitive: model.upgrade_enabled,
                                        connect_clicked[sender] => move |_| {
                                            sender.input(ContentDetailMsg::Upgrade);
                                        },
                                    },
                                },
                            },

                            #[local_ref]
                            links_group -> adw::PreferencesGroup {},
                        },
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let ContentDetailInit {
            window,
            title,
            version,
            description,
            filename,
            disabled,
            icon,
            icon_url,
            icon_name,
            links,
            upgrade_enabled,
            source,
            icons,
        } = init;

        let dialog_title = if title.trim().is_empty() {
            "内容详情".to_string()
        } else {
            format!("{} 详情", title.trim())
        };
        let version = version
            .map(|version| version.trim().to_string())
            .filter(|version| !version.is_empty());
        let filename_text = if filename.trim().is_empty() {
            String::new()
        } else {
            format!("文件：{filename}")
        };

        let header_icon = OnlineIcon::new(72, 72, icon_name, 48);
        if let Some(bytes) = icon {
            let sender = sender.clone();
            relm4::spawn(async move {
                let icon = relm4::spawn_blocking(move || decode_texture(bytes).1)
                    .await
                    .ok()
                    .flatten();
                let _ = sender.input_sender().send(ContentDetailMsg::Icon(icon));
            });
        }
        if let Some(url) = icon_url {
            let sender = sender.clone();
            spawn_icon_load(source, icons, url, move |icon| {
                let _ = sender.input_sender().send(ContentDetailMsg::Icon(icon));
            });
        }

        let links_group = build_links(&links);
        let model = Self {
            dialog_title,
            title,
            version,
            description,
            filename_text,
            disabled,
            upgrade_text: None,
            upgrade_enabled,
            icon: header_icon,
        };
        let icon_widget = model.icon.widget().clone();
        let widgets = view_output!();
        let dialog = root;
        glib::idle_add_local_once(move || dialog.present(Some(&window)));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ContentDetailMsg::Upgrade => {
                if self.upgrade_text.is_some() && self.upgrade_enabled {
                    self.upgrade_enabled = false;
                    let _ = sender.output(ContentDetailOut::Upgrade);
                }
            }
            ContentDetailMsg::Closed => {
                let _ = sender.output(ContentDetailOut::Closed);
            }
            ContentDetailMsg::Icon(icon) => {
                self.icon.set_icon(icon.as_ref());
            }
            ContentDetailMsg::SetUpgradeEnabled(enabled) => {
                self.upgrade_enabled = enabled;
            }
            ContentDetailMsg::UpdateFound(text) => {
                self.upgrade_text = Some(text);
            }
        }
    }
}

fn build_links(links: &[PlatformLink]) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().build();
    if links.is_empty() {
        group.set_visible(false);
        return group;
    }
    for link in links {
        let row = adw::ActionRow::builder()
            .title(format!("在 {} 查看", link.provider.display_name()))
            .subtitle(&link.url)
            .subtitle_lines(1)
            .activatable(true)
            .build();
        row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        let url = link.url.clone();
        row.connect_activated(move |_| open_uri(&url));
        group.add(&row);
    }
    group
}

fn open_uri(uri: &str) {
    let launcher = gtk::UriLauncher::new(uri);
    launcher.launch(
        relm4::main_adw_application().active_window().as_ref(),
        None::<&gtk::gio::Cancellable>,
        |_| {},
    );
}
