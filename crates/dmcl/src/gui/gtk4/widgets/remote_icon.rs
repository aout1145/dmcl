//! 在线内容图标组件：带占位图标的异步加载显示控件。
//!
//! 加载走完整组件的 `CommandOutput`（`oneshot_command`），视图只根据模型里的纹理是否
//! 已到达声明式刷新；避免把图标控件句柄存进父组件 Model。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::prelude::*;

use dmcl_mirror::Source;

use crate::gui::gtk4::widgets::online_icon::{IconCache, load_icon};

pub(crate) struct RemoteIconInit {
    pub(crate) container_size: i32,
    pub(crate) icon_size: i32,
    pub(crate) fallback_icon: &'static str,
    pub(crate) fallback_pixel_size: i32,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
    pub(crate) url: Option<String>,
}

#[derive(Debug)]
pub(crate) enum RemoteIconMsg {
    Start,
}

#[derive(Debug)]
pub(crate) enum RemoteIconCmd {
    Loaded(Option<gdk::Texture>),
}

pub(crate) struct RemoteIcon {
    container_size: i32,
    icon_size: i32,
    fallback_icon: &'static str,
    fallback_pixel_size: i32,
    source: Source,
    icons: IconCache,
    url: Option<String>,
    started: bool,
    icon: Option<gdk::Texture>,
}

#[relm4::component(pub(crate))]
impl Component for RemoteIcon {
    type Init = RemoteIconInit;
    type Input = RemoteIconMsg;
    type Output = ();
    type CommandOutput = RemoteIconCmd;

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Horizontal,
            set_halign: gtk::Align::Center,
            set_valign: gtk::Align::Center,
            set_size_request: (model.container_size, model.container_size),

            adw::Clamp {
                set_maximum_size: model.icon_size,
                set_tightening_threshold: model.icon_size,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,
                #[watch]
                set_visible: model.icon.is_some(),

                gtk::Picture {
                    set_content_fit: gtk::ContentFit::Contain,
                    set_can_shrink: true,
                    #[watch]
                    set_paintable: model.icon.as_ref(),
                },
            },

            gtk::Image {
                set_icon_name: Some(model.fallback_icon),
                set_pixel_size: model.fallback_pixel_size,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,
                add_css_class: "dim-label",
                #[watch]
                set_visible: model.icon.is_none(),
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let RemoteIconInit {
            container_size,
            icon_size,
            fallback_icon,
            fallback_pixel_size,
            source,
            icons,
            url,
        } = init;
        let model = RemoteIcon {
            container_size,
            icon_size,
            fallback_icon,
            fallback_pixel_size,
            source,
            icons,
            url,
            started: false,
            icon: None,
        };
        let widgets = view_output!();
        let input = sender.input_sender().clone();
        root.connect_map(move |_| {
            let _ = input.send(RemoteIconMsg::Start);
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            RemoteIconMsg::Start => {
                if self.started || self.url.is_none() {
                    return;
                }
                self.started = true;
                let source = self.source.clone();
                let icons = std::sync::Arc::clone(&self.icons);
                let url = self.url.clone().unwrap_or_default();
                sender.oneshot_command(async move {
                    let icon = load_icon(&source, &icons, &url).await;
                    RemoteIconCmd::Loaded(icon)
                });
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            RemoteIconCmd::Loaded(icon) => self.icon = icon,
        }
    }
}
