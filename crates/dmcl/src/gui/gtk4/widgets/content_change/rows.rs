//! 对话框的节点行与依赖行工厂组件。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use super::super::remote_icon::{RemoteIcon, RemoteIconInit};
use super::derive::{AddRowAction, AddRowInit, NodeRowInit};

#[derive(Debug)]
pub(crate) enum NodeRowMsg {
    Open,
    Edit,
    Remove,
}

#[derive(Debug)]
pub(crate) enum NodeRowOut {
    Open(String),
    Edit(String),
    Remove(String),
}

pub(super) fn title_with_provider(title: &str, provider: &str) -> String {
    format!(
        "{} <span size=\"small\" alpha=\"60%\">{}</span>",
        glib::markup_escape_text(title),
        glib::markup_escape_text(provider)
    )
}

pub(super) struct NodeRow {
    slug: String,
    title_markup: String,
    subtitle_markup: String,
    badge: &'static str,
    url: Option<String>,
    icon: Controller<RemoteIcon>,
}

#[relm4::factory(pub(super))]
impl FactoryComponent for NodeRow {
    type Init = NodeRowInit;
    type Input = NodeRowMsg;
    type Output = NodeRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: true,
            set_activatable: self.url.is_some(),
            set_title: &self.title_markup,
            set_title_lines: 1,
            set_subtitle: &self.subtitle_markup,
            set_subtitle_lines: 1,

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                icon_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Label {
                set_label: self.badge,
                add_css_class: "dmcl-content-badge",
                add_css_class: "dim-label",
                set_valign: gtk::Align::Center,
            },

            add_suffix = &gtk::Button::from_icon_name("document-edit-symbolic") {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                set_tooltip_text: Some("更改版本"),
                connect_clicked[sender] => move |_| {
                    sender.input(NodeRowMsg::Edit);
                },
            },

            add_suffix = &gtk::Button::from_icon_name("user-trash-symbolic") {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                set_tooltip_text: Some("移除"),
                connect_clicked[sender] => move |_| {
                    sender.input(NodeRowMsg::Remove);
                },
            },

            connect_activated[sender] => move |_| {
                sender.input(NodeRowMsg::Open);
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let NodeRowInit {
            slug,
            title,
            provider,
            subtitle,
            badge,
            icon_url,
            icon_name,
            url,
            source,
            icons,
        } = init;
        let icon = RemoteIcon::builder()
            .launch(RemoteIconInit {
                container_size: 40,
                icon_size: 40,
                fallback_icon: icon_name,
                fallback_pixel_size: 28,
                source,
                icons,
                url: icon_url,
            })
            .detach();
        Self {
            slug,
            title_markup: title_with_provider(&title, &provider),
            subtitle_markup: glib::markup_escape_text(&subtitle).to_string(),
            badge,
            url,
            icon,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let icon_widget = self.icon.widget().clone();
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            NodeRowMsg::Open => {
                if let Some(url) = &self.url {
                    let _ = sender.output(NodeRowOut::Open(url.clone()));
                }
            }
            NodeRowMsg::Edit => {
                let _ = sender.output(NodeRowOut::Edit(self.slug.clone()));
            }
            NodeRowMsg::Remove => {
                let _ = sender.output(NodeRowOut::Remove(self.slug.clone()));
            }
        }
    }
}

#[derive(Debug)]
pub(crate) enum AddRowMsg {
    Open,
    Add,
}

#[derive(Debug)]
pub(crate) enum AddRowOut {
    Open(String),
    Add(AddRowAction),
}

pub(super) struct AddRow {
    title_markup: String,
    subtitle_markup: String,
    url: Option<String>,
    tooltip: &'static str,
    action: Option<AddRowAction>,
    icon: Controller<RemoteIcon>,
}

#[relm4::factory(pub(super))]
impl FactoryComponent for AddRow {
    type Init = AddRowInit;
    type Input = AddRowMsg;
    type Output = AddRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: true,
            set_activatable: self.url.is_some(),
            set_title: &self.title_markup,
            set_title_lines: 1,
            set_subtitle: &self.subtitle_markup,
            set_subtitle_lines: 1,

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                icon_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Button::from_icon_name("list-add-symbolic") {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                set_tooltip_text: Some(self.tooltip),
                #[watch]
                set_visible: self.action.is_some(),
                connect_clicked[sender] => move |_| {
                    sender.input(AddRowMsg::Add);
                },
            },

            connect_activated[sender] => move |_| {
                sender.input(AddRowMsg::Open);
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let AddRowInit {
            title,
            provider,
            subtitle,
            icon_url,
            icon_name,
            url,
            tooltip,
            action,
            source,
            icons,
        } = init;
        let icon = RemoteIcon::builder()
            .launch(RemoteIconInit {
                container_size: 32,
                icon_size: 32,
                fallback_icon: icon_name,
                fallback_pixel_size: 24,
                source,
                icons,
                url: icon_url,
            })
            .detach();
        Self {
            title_markup: title_with_provider(&title, &provider),
            subtitle_markup: glib::markup_escape_text(&subtitle).to_string(),
            url,
            tooltip,
            action,
            icon,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let icon_widget = self.icon.widget().clone();
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            AddRowMsg::Open => {
                if let Some(url) = &self.url {
                    let _ = sender.output(AddRowOut::Open(url.clone()));
                }
            }
            AddRowMsg::Add => {
                if let Some(action) = &self.action {
                    let _ = sender.output(AddRowOut::Add(action.clone()));
                }
            }
        }
    }
}
