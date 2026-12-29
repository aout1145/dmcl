//! 根目录菜单里的一行。

use std::path::PathBuf;

use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

pub(super) struct RootRow {
    pub(super) name: String,
    pub(super) path: PathBuf,
    pub(super) open: bool,
}

/// 根目录行发出的动作；带索引，由 Header 查回 root 名字。
#[derive(Debug)]
pub(crate) enum RootRowOut {
    Open(DynamicIndex),
}

/// 根目录行的消息。
#[derive(Debug)]
pub(crate) enum RootRowMsg {
    SetOpen(bool),
}

#[relm4::factory(pub(super))]
impl FactoryComponent for RootRow {
    type Init = (String, PathBuf);
    type Input = RootRowMsg;
    type Output = RootRowOut;
    type CommandOutput = ();
    type ParentWidget = gtk::Box;
    type Index = DynamicIndex;

    view! {
        root = gtk::Box {
            set_orientation: gtk::Orientation::Horizontal,
            set_spacing: 4,
            add_css_class: "dmcl-root-row",

            gtk::Button {
                add_css_class: "flat",
                set_hexpand: true,
                set_tooltip_text: Some("打开这个根目录的主页"),
                connect_clicked[sender, index] => move |button| {
                    // 等这次点击完全结束再收菜单，避免 popover 消失后同一次点击漏到页面上。
                    if let Some(popover) = button
                        .ancestor(gtk::Popover::static_type())
                        .and_downcast::<gtk::Popover>()
                    {
                        gtk::glib::idle_add_local_once(move || popover.popdown());
                    } else if let Some(menu_button) = button
                        .ancestor(gtk::MenuButton::static_type())
                        .and_downcast::<gtk::MenuButton>()
                    {
                        gtk::glib::idle_add_local_once(move || menu_button.set_active(false));
                    }
                    let _ = sender.output(RootRowOut::Open(index.clone()));
                },

                #[wrap(Some)]
                set_child = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 8,

                    // 勾选位固定占宽，未打开时也留空，保证所有根目录名字对齐。
                    gtk::Box {
                        set_width_request: 16,
                        set_halign: gtk::Align::Start,
                        set_valign: gtk::Align::Center,

                        gtk::Image {
                            set_icon_name: Some("object-select-symbolic"),
                            set_pixel_size: 16,
                            #[watch]
                            set_visible: self.open,
                        },
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 1,

                        gtk::Label {
                            set_label: &self.name,
                            set_xalign: 0.0,
                        },

                        gtk::Label {
                            set_label: &self.path.display().to_string(),
                            set_xalign: 0.0,
                            add_css_class: "caption",
                            add_css_class: "dim-label",
                        },
                    },
                },
            },
        }
    }

    fn init_model(
        (name, path): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        Self {
            name,
            path,
            open: false,
        }
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            RootRowMsg::SetOpen(open) => self.open = open,
        }
    }
}
