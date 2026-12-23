//! 单个实例磁贴（工厂组件）：图标 + 名称；运行中时右上角有小绿点。
//!
//! 磁贴只负责渲染自己的模型，选中/启动由父组件决定；点击和双击通过
//! [`CardOut`] 上报。

use relm4::adw;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use super::state::InstanceState;
use crate::gui::gtk4::widgets::instance_icon::InstanceIcon;

/// 磁贴的初始化数据。
#[derive(Debug)]
pub(crate) struct InstanceCardInit {
    pub(crate) name: String,
    pub(crate) state: InstanceState,
    pub(crate) selected: bool,
    pub(crate) icon: Option<InstanceIcon>,
}

/// 磁贴发给主页的消息。直接带实例名，分组重建后索引变化也不会指错。
#[derive(Debug)]
pub(crate) enum CardOut {
    Select(String),
    Launch(String),
}

/// 主页发给磁贴的状态同步消息。
#[derive(Debug)]
pub(crate) enum CardMsg {
    Sync {
        state: InstanceState,
        selected: bool,
    },
}

/// 一个实例磁贴的模型。
#[derive(Debug)]
pub(crate) struct InstanceCard {
    pub(crate) name: String,
    pub(crate) state: InstanceState,
    pub(crate) selected: bool,
    /// 已装载的实例图标；装载失败或幽灵卡片没有图标时显示首字母头像。
    image: Option<gdk::Texture>,
}

impl InstanceCard {
    fn css_classes(&self) -> Vec<&'static str> {
        let mut classes = vec!["flat"];
        if self.selected {
            classes.push("dmcl-instance-selected");
        }
        classes
    }
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for InstanceCard {
    type Init = InstanceCardInit;
    type Input = CardMsg;
    type Output = CardOut;
    type CommandOutput = ();
    type ParentWidget = adw::WrapBox;
    type Index = DynamicIndex;

    view! {
        root = gtk::Button {
            set_has_frame: false,
            set_hexpand: false,
            set_width_request: 136,
            set_tooltip_text: Some(&self.name),
            #[watch]
            set_css_classes: &self.css_classes(),
            connect_clicked[sender, name = self.name.clone()] => move |_| {
                let _ = sender.output(CardOut::Select(name.clone()));
            },
            // 双击启动：捕获阶段处理，避免被按钮自己的 clicked 吞掉。
            add_controller = gtk::GestureClick {
                set_propagation_phase: gtk::PropagationPhase::Capture,
                connect_pressed[sender, name = self.name.clone()] => move |_, n_press, _, _| {
                    if n_press >= 2 {
                        let _ = sender.output(CardOut::Launch(name.clone()));
                    }
                },
            },

            gtk::Overlay {
                gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 4,
                    set_halign: gtk::Align::Center,
                    set_margin_top: 6,
                    set_margin_bottom: 6,
                    set_margin_start: 8,
                    set_margin_end: 8,

                    // 实例图标按原比例完整显示，不做圆形裁剪。
                    gtk::Box {
                        set_size_request: (48, 48),
                        set_halign: gtk::Align::Center,
                        set_valign: gtk::Align::Center,

                        adw::Clamp {
                            set_maximum_size: 48,
                            set_tightening_threshold: 48,
                            #[watch]
                            set_visible: self.image.is_some(),

                            gtk::Picture {
                                set_content_fit: gtk::ContentFit::Contain,
                                set_can_shrink: true,
                                #[watch]
                                set_paintable: self.image.as_ref(),
                            },
                        },

                        // 没有图标（幽灵卡片或装载失败）时退回首字母头像。
                        adw::Avatar {
                            set_size: 48,
                            set_text: Some(&self.name),
                            set_show_initials: true,
                            #[watch]
                            set_visible: self.image.is_none(),
                        },
                    },

                    // 最多三行，和 GNOME Files 一样；短名字不会硬撑高度。
                    gtk::Label {
                        set_label: &self.name,
                        set_justify: gtk::Justification::Center,
                        set_wrap: true,
                        set_wrap_mode: gtk::pango::WrapMode::WordChar,
                        set_lines: 3,
                        set_ellipsize: gtk::pango::EllipsizeMode::End,
                        set_width_chars: 12,
                        set_max_width_chars: 12,
                        set_yalign: 0.0,
                    },
                },

                // 运行中：右上角的小绿点（symbolic 圆点 + success 颜色）。
                add_overlay = &gtk::Image {
                    set_icon_name: Some("media-record-symbolic"),
                    add_css_class: "success",
                    set_pixel_size: 20,
                    set_halign: gtk::Align::End,
                    set_valign: gtk::Align::Start,
                    set_margin_top: 6,
                    set_margin_end: 4,
                    // 绿点只表示游戏进程真的在跑，启动链阶段不算。
                    #[watch]
                    set_visible: self.state == InstanceState::Running,
                },
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        Self {
            name: init.name,
            state: init.state,
            selected: init.selected,
            image: init.icon.and_then(|icon| icon.texture()),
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
        widgets
    }

    fn update(&mut self, message: CardMsg, _sender: FactorySender<Self>) {
        match message {
            CardMsg::Sync { state, selected } => {
                self.state = state;
                self.selected = selected;
            }
        }
    }
}
