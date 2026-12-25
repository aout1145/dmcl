//! 取消更改确认框：说明依赖关系、连带取消项并做最终确认。

use std::sync::Arc;

use dmcl_content::ContentType;
use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::pages::download::content::content_icon_name;
use crate::gui::gtk4::widgets::online_icon::IconCache;
use crate::gui::gtk4::widgets::remote_icon::{RemoteIcon, RemoteIconInit};
use crate::gui::gtk4::{dialog_scroll_content, set_dialog_bottom_margins};

pub(super) struct RemovalRow {
    pub(super) name: String,
    pub(super) provider: &'static str,
    pub(super) subtitle: String,
    pub(super) icon_url: Option<String>,
}

pub(super) struct RemovalSection {
    pub(super) heading: String,
    pub(super) rows: Vec<RemovalRow>,
}

pub(super) struct RemoveDialogInit {
    pub(super) window: gtk::Window,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) confirm_label: String,
    pub(super) kind: ContentType,
    pub(super) source: Source,
    pub(super) icons: IconCache,
    pub(super) sections: Vec<RemovalSection>,
}

#[derive(Debug)]
pub(crate) enum RemovalOut {
    Confirmed,
    Closed,
}

#[derive(Debug)]
pub(super) enum RemovalMsg {
    Confirm,
    Cancel,
    Closed,
}

pub(super) struct RemoveDialog {
    title: String,
    body: String,
    confirm_label: String,
    _icons: Vec<Controller<RemoteIcon>>,
}

fn build_card(
    rows: Vec<RemovalRow>,
    kind: ContentType,
    source: Source,
    icons: IconCache,
) -> (gtk::Box, Vec<Controller<RemoteIcon>>) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.set_hexpand(true);
    card.add_css_class("dmcl-content-change-card");
    let mut controllers = Vec::new();
    for (index, info) in rows.into_iter().enumerate() {
        if index > 0 {
            let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
            separator.set_margin_start(54);
            separator.set_margin_end(12);
            card.append(&separator);
        }
        let icon = RemoteIcon::builder()
            .launch(RemoteIconInit {
                container_size: 32,
                icon_size: 32,
                fallback_icon: content_icon_name(kind),
                fallback_pixel_size: 24,
                source: source.clone(),
                icons: Arc::clone(&icons),
                url: info.icon_url,
            })
            .detach();
        let icon_widget = icon.widget().clone();
        controllers.push(icon);

        let title = gtk::Label::new(Some(&info.name));
        title.set_xalign(0.0);
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);

        let subtitle = gtk::Label::new(Some(&format!("{} · {}", info.provider, info.subtitle)));
        subtitle.set_xalign(0.0);
        subtitle.set_wrap(true);
        subtitle.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        subtitle.add_css_class("caption");
        subtitle.add_css_class("dim-label");

        let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
        texts.set_hexpand(true);
        texts.set_valign(gtk::Align::Center);
        texts.append(&title);
        texts.append(&subtitle);

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.set_margin_top(8);
        row.set_margin_bottom(8);
        row.set_margin_start(12);
        row.set_margin_end(12);
        row.append(&icon_widget);
        row.append(&texts);
        card.append(&row);
    }
    (card, controllers)
}

fn populate_sections(
    container: &gtk::Box,
    sections: Vec<RemovalSection>,
    kind: ContentType,
    source: Source,
    icons: IconCache,
) -> Vec<Controller<RemoteIcon>> {
    let mut controllers = Vec::new();
    for section in sections {
        if section.rows.is_empty() {
            continue;
        }
        let block = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let heading = gtk::Label::new(Some(&section.heading));
        heading.set_xalign(0.0);
        heading.set_wrap(true);
        heading.add_css_class("heading");
        block.append(&heading);
        let (card, mut icon_controllers) =
            build_card(section.rows, kind, source.clone(), Arc::clone(&icons));
        controllers.append(&mut icon_controllers);
        block.append(&card);
        container.append(&block);
    }
    controllers
}

#[relm4::component(pub(super))]
impl Component for RemoveDialog {
    type Init = RemoveDialogInit;
    type Input = RemovalMsg;
    type Output = RemovalOut;
    type CommandOutput = ();

    view! {
        adw::Dialog {
            set_title: &model.title,
            set_content_width: 560,
            connect_closed[sender] => move |_| {
                sender.input(RemovalMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    set_propagate_natural_height: true,
                    set_max_content_height: 460,
                    add_css_class: "dmcl-content-change-scroll",

                    dialog_scroll_content(14) {
                        gtk::Label {
                            set_label: &model.body,
                            set_xalign: 0.0,
                            set_wrap: true,
                            set_wrap_mode: gtk::pango::WrapMode::WordChar,
                        },

                        #[name(sections)]
                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 14,
                            set_hexpand: true,
                        },
                    },
                },

                add_bottom_bar: actions = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 8,
                    set_margin_top: 6,

                    gtk::Box {
                        set_hexpand: true,
                    },

                    gtk::Button::with_label("返回") {
                        connect_clicked[sender] => move |_| {
                            sender.input(RemovalMsg::Cancel);
                        },
                    },

                    gtk::Button::with_label(&model.confirm_label) {
                        add_css_class: "suggested-action",
                        connect_clicked[sender] => move |_| {
                            sender.input(RemovalMsg::Confirm);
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
        let RemoveDialogInit {
            window,
            title,
            body,
            confirm_label,
            kind,
            source,
            icons,
            sections: section_data,
        } = init;
        let model = Self {
            title,
            body,
            confirm_label,
            _icons: Vec::new(),
        };
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.actions);
        let mut model = model;
        model._icons = populate_sections(&widgets.sections, section_data, kind, source, icons);

        let dialog = root;
        gtk::glib::idle_add_local_once(move || {
            dialog.present(Some(&window));
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            RemovalMsg::Confirm => {
                let _ = sender.output(RemovalOut::Confirmed);
                root.close();
            }
            RemovalMsg::Cancel => {
                root.close();
            }
            RemovalMsg::Closed => {
                let _ = sender.output(RemovalOut::Closed);
            }
        }
    }
}
