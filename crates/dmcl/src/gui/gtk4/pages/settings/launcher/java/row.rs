//! Java 管理分类里的单个 Java 行。
//!
//! 行只在页面可见且还没有缓存结果时发起探测；探测结果既更新行自己的展示，
//! 也通过输出回传给页面写入共享缓存。

use std::path::PathBuf;

use dmcl_java::JavaDetails;
use dmcl_mcmeta::layout::absolute;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::JavaConfig;
use crate::gui::gtk4::pages::settings::common::{details_arch_text, details_title, drag_list};

/// 一行的探测状态。
#[derive(Debug)]
enum RowState {
    /// 还没有发起探测。
    Pending,
    /// 探测命令执行中。
    Probing,
    /// 已拿到可用的探测结果。
    Ready(JavaDetails),
    /// 探测失败或结果不可用。
    Failed,
}

/// Java 行的初始化参数。
pub(super) struct JavaRowInit {
    pub(super) name: String,
    pub(super) java: JavaConfig,
    pub(super) details: Option<JavaDetails>,
}

/// Java 行发出的动作；带上名字，避免列表顺序变化后索引失效。
#[derive(Debug)]
pub(super) enum JavaRowOut {
    Edit(String),
    Remove(String),
    Move(drag_list::DragMove),
    Probed { path: PathBuf, details: JavaDetails },
}

/// Java 行收到的消息。
#[derive(Debug)]
pub(super) enum JavaRowMsg {
    /// 页面可见：还没探测过就执行一次 Java。
    Probe,
    Edit,
    Remove,
    Move(drag_list::DragMove),
}

/// Java 行的后台命令结果。
#[derive(Debug)]
pub(super) enum JavaRowCmd {
    Probed(Result<JavaDetails, String>),
}

/// 一个 Java 行：标题显示 JDK/JRE 与完整版本，右侧供应商与架构，下方是路径。
pub(super) struct JavaRow {
    name: String,
    java: JavaConfig,
    state: RowState,
    subtitle: String,
}

impl JavaRow {
    fn is_loading(&self) -> bool {
        matches!(self.state, RowState::Pending | RowState::Probing)
    }

    fn has_info(&self) -> bool {
        !self.is_loading()
    }

    fn title(&self) -> String {
        match &self.state {
            RowState::Pending | RowState::Probing => String::new(),
            RowState::Ready(details) => details_title(details),
            RowState::Failed => format!("Java {}", self.java.major),
        }
    }

    fn info_text(&self) -> String {
        match &self.state {
            RowState::Pending | RowState::Probing => String::new(),
            RowState::Ready(details) => details_arch_text(details),
            RowState::Failed => self.java.arch.name().to_string(),
        }
    }

    fn start_probe(&mut self, sender: &FactorySender<Self>) {
        if !matches!(self.state, RowState::Pending) {
            return;
        }
        self.state = RowState::Probing;
        let path = absolute(&self.java.path);
        sender.oneshot_command(async move {
            let result = JavaDetails::probe(path)
                .await
                .map_err(|err| err.to_string());
            JavaRowCmd::Probed(result)
        });
    }
}

#[relm4::factory(pub(super))]
impl FactoryComponent for JavaRow {
    type Init = JavaRowInit;
    type Input = JavaRowMsg;
    type Output = JavaRowOut;
    type CommandOutput = JavaRowCmd;
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            // Java 名和路径由用户输入，不能按 Pango 标记解析。
            set_use_markup: false,
            #[watch]
            set_title: &self.title(),
            set_subtitle: &self.subtitle,

            #[name(drag_handle)]
            add_prefix = &gtk::Image {},

            add_suffix = &gtk::Label {
                #[watch]
                set_label: &self.info_text(),
                #[watch]
                set_visible: self.has_info(),
                add_css_class: "dim-label",
                add_css_class: "caption",
                set_valign: gtk::Align::Center,
            },

            add_suffix = &adw::Spinner {
                #[watch]
                set_visible: self.is_loading(),
                set_valign: gtk::Align::Center,
            },

            add_suffix = &gtk::Button {
                set_icon_name: "document-edit-symbolic",
                set_tooltip_text: Some("编辑"),
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(JavaRowMsg::Edit);
                },
            },

            add_suffix = &gtk::Button {
                set_icon_name: "user-trash-symbolic",
                set_tooltip_text: Some("删除"),
                add_css_class: "flat",
                add_css_class: "error",
                set_valign: gtk::Align::Center,
                connect_clicked[sender] => move |_| {
                    sender.input(JavaRowMsg::Remove);
                },
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let subtitle = absolute(dmcl_java::executable(&init.java.path))
            .display()
            .to_string();
        let state = match init.details {
            Some(details) => RowState::Ready(details),
            None => RowState::Pending,
        };
        Self {
            name: init.name,
            java: init.java,
            state,
            subtitle,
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
            self.name.clone(),
            move |mv| {
                let _ = input.send(JavaRowMsg::Move(mv));
            },
        );
        widgets
    }

    fn update(&mut self, message: JavaRowMsg, sender: FactorySender<Self>) {
        match message {
            JavaRowMsg::Probe => self.start_probe(&sender),
            JavaRowMsg::Edit => {
                let _ = sender.output(JavaRowOut::Edit(self.name.clone()));
            }
            JavaRowMsg::Remove => {
                let _ = sender.output(JavaRowOut::Remove(self.name.clone()));
            }
            JavaRowMsg::Move(mv) => {
                let _ = sender.output(JavaRowOut::Move(mv));
            }
        }
    }

    fn update_cmd(&mut self, message: JavaRowCmd, sender: FactorySender<Self>) {
        match message {
            JavaRowCmd::Probed(result) => match result {
                Ok(details) if details.is_usable() => {
                    self.state = RowState::Ready(details.clone());
                    let _ = sender.output(JavaRowOut::Probed {
                        path: absolute(&self.java.path),
                        details,
                    });
                }
                _ => self.state = RowState::Failed,
            },
        }
    }
}
