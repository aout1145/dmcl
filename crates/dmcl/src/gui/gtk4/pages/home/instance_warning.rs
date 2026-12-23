//! 实例配置警告的启动前确认框。
//!
//! 加载时发现恢复需要已经先备份原文件并写回修复结果（或默认配置）；弹窗说明备份与写回
//! 结果，确认后使用恢复后的配置启动。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::config::{ConfigError, LaunchConfig};
use crate::gui::gtk4::app::config_warning::{backup_and_writeback_summary, warning_message};
use crate::gui::gtk4::dialog_content;

/// 警告确认框的初始化快照。
pub(crate) struct InstanceWarningInit {
    pub(crate) name: String,
    pub(crate) token: u64,
    pub(crate) launch: LaunchConfig,
    pub(crate) error: ConfigError,
}

/// 警告确认框发给主页的输出。
#[derive(Debug)]
pub(crate) enum InstanceWarningOut {
    Continue {
        name: String,
        token: u64,
        launch: LaunchConfig,
    },
    Cancelled {
        name: String,
        token: u64,
    },
    /// 对话框已关闭，父组件可以释放控制器。
    Closed,
}

/// 警告确认框收到的消息。
#[derive(Debug)]
pub(crate) enum InstanceWarningMsg {
    Continue,
    Cancel,
    Closed,
}

/// 一条警告的列表行。
struct WarningItem {
    message: String,
    detail: String,
}

#[relm4::factory]
impl FactoryComponent for WarningItem {
    type Init = (String, String);
    type Input = ();
    type Output = ();
    type CommandOutput = ();
    type ParentWidget = gtk::Box;
    type Index = DynamicIndex;

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_spacing: 2,

            gtk::Label {
                set_label: &self.message,
                set_xalign: 0.0,
                set_wrap: true,
                set_max_width_chars: 48,
                add_css_class: "heading",
            },

            gtk::Label {
                set_label: &self.detail,
                set_xalign: 0.0,
                set_wrap: true,
                set_max_width_chars: 52,
                add_css_class: "caption",
                add_css_class: "dim-label",
            },
        }
    }

    fn init_model(
        (message, detail): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        Self { message, detail }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        _sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();
        widgets
    }
}

/// 实例配置警告确认框。
pub(crate) struct InstanceWarningDialog {
    dialog: adw::Dialog,
    name: String,
    token: u64,
    launch: LaunchConfig,
    body: String,
    /// 已经通过按钮确认 / 取消；关闭信号只需通知父组件释放控制器。
    resolved: bool,
    warnings: FactoryVecDeque<WarningItem>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for InstanceWarningDialog {
    type Init = InstanceWarningInit;
    type Input = InstanceWarningMsg;
    type Output = InstanceWarningOut;

    view! {
        adw::Dialog {
            set_title: "实例配置有警告",
            set_content_width: 520,
            connect_closed[sender] => move |_| {
                sender.input(InstanceWarningMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &dialog_content(12) {
                    append = &gtk::Label {
                        set_label: model.body.as_str(),
                        set_visible: !model.body.is_empty(),
                        set_wrap: true,
                        set_xalign: 0.0,
                    },

                    append = &gtk::ScrolledWindow {
                        set_hscrollbar_policy: gtk::PolicyType::Never,
                        set_max_content_height: 320,
                        set_propagate_natural_height: true,

                        #[local_ref]
                        warnings_widget -> gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 10,
                        },
                    },

                    append = &gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,
                        set_halign: gtk::Align::End,

                        append = &gtk::Button {
                            set_label: "取消",
                            connect_clicked[sender] => move |_| {
                                sender.input(InstanceWarningMsg::Cancel);
                            },
                        },

                        append = &gtk::Button {
                            set_label: "继续启动",
                            add_css_class: "suggested-action",
                            connect_clicked[sender] => move |_| {
                                sender.input(InstanceWarningMsg::Continue);
                            },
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
        let InstanceWarningInit {
            name,
            token,
            launch,
            error,
        } = init;
        let mut warnings = FactoryVecDeque::builder()
            .launch(gtk::Box::new(gtk::Orientation::Vertical, 10))
            .detach();
        {
            let mut guard = warnings.guard();
            for warning in &error.warnings {
                guard.push_back((warning_message(warning), warning.reason.clone()));
            }
        }
        let model = InstanceWarningDialog {
            dialog: root.clone(),
            name,
            token,
            launch,
            body: backup_and_writeback_summary(&error).unwrap_or_default(),
            resolved: false,
            warnings,
        };
        let warnings_widget = model.warnings.widget();
        let widgets = view_output!();
        let parent = relm4::main_adw_application().active_window();
        glib::idle_add_local_once(move || {
            root.present(parent.as_ref());
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            InstanceWarningMsg::Continue => {
                self.resolved = true;
                let _ = sender.output(InstanceWarningOut::Continue {
                    name: self.name.clone(),
                    token: self.token,
                    launch: self.launch.clone(),
                });
                self.dialog.close();
            }
            InstanceWarningMsg::Cancel => {
                self.resolved = true;
                let _ = sender.output(InstanceWarningOut::Cancelled {
                    name: self.name.clone(),
                    token: self.token,
                });
                self.dialog.close();
            }
            InstanceWarningMsg::Closed => {
                if !self.resolved {
                    let _ = sender.output(InstanceWarningOut::Cancelled {
                        name: self.name.clone(),
                        token: self.token,
                    });
                }
                let _ = sender.output(InstanceWarningOut::Closed);
            }
        }
    }
}
