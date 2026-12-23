//! 自制的提示堆叠。
//!
//! `AdwToastOverlay` 一次只显示一条，新的会顶掉旧的。这里用一个竖直的提示层：新的加在
//! 已有的**下面**，每条停留 `TOAST_SECONDS` 秒后淡出下滑消失；超过上限先让最老的淡出。
//!
//! 提示分两种作用域：应用级始终显示；页面级只在页面可见时显示，页面隐藏时直接丢弃。
//!
//! 提示层在主窗口内容之上；libadwaita 没有公开接口把自定义控件放进模态 `AdwDialog`
//! 之上，所以对话框打开时会盖住提示。
//!
//! 每条提示只占一行，超长文字省略；颜色取自主题，深色 / 浅色模式都能跟着变。

use std::time::Duration;

use relm4::gtk;
use relm4::gtk::glib;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

/// 最多同时显示几条（退场中的不算）。
const MAX_TOASTS: usize = 4;
/// 每条停留多久（秒）后开始退场。
const TOAST_SECONDS: u64 = 4;
/// 进场动画时长（毫秒）：淡入 + 上滑。
const ENTER_MS: u32 = 240;
/// 退场动画时长（毫秒）：淡出 + 下滑。
const EXIT_MS: u32 = 180;

/// 提示层的样式：圆角胶囊 + 阴影。
///
/// 背景和前景都取主题的 card 色，跟随深色 / 浅色模式切换；不要写死颜色。
pub(crate) const CSS: &str = "\
.dmcl-toast { padding: 8px 14px; border-radius: 9999px; box-shadow: 0 2px 8px 0 rgba(0, 0, 0, 0.18); background-color: @card_bg_color; color: @card_fg_color; }";

/// 提示服务：向提示层组件发消息，自己只持有发送端。
#[derive(Clone)]
pub(crate) struct ToastService {
    input: relm4::Sender<ToastMsg>,
}

impl ToastService {
    pub(crate) fn new(input: relm4::Sender<ToastMsg>) -> Self {
        Self { input }
    }

    /// 应用级提示：不检查页面，直接显示。
    pub(crate) fn global_toast(&self, text: &str) {
        let _ = self.input.send(ToastMsg::Show(text.to_string()));
    }

    /// 页面级提示：页面当前不可见时直接丢弃，不排队。
    pub(crate) fn page_toast(&self, page: &PageToast, text: &str) {
        if page.is_visible() {
            self.global_toast(text);
        }
    }
}

/// 页面私有的 toast 句柄：只用来判断页面是否可见，不持有页面强引用。
#[derive(Clone)]
pub(crate) struct PageToast {
    root: glib::WeakRef<gtk::Widget>,
}

impl PageToast {
    pub(crate) fn new(root: &impl IsA<gtk::Widget>) -> Self {
        let root: gtk::Widget = root.clone().upcast();
        Self {
            root: root.downgrade(),
        }
    }

    /// 页面根控件还在、并且已经映射时才算可见。
    fn is_visible(&self) -> bool {
        self.root.upgrade().is_some_and(|root| root.is_mapped())
    }
}

/// 提示层组件收到的消息。
#[derive(Debug)]
pub(crate) enum ToastMsg {
    /// 新增一条提示。
    Show(String),
    /// 某条提示退场动画结束，可以从列表里移除。
    Finished(u64),
}

/// 提示层：用工厂列表维护同时显示的提示。
pub(crate) struct ToastHost {
    toasts: FactoryVecDeque<ToastRow>,
    next_id: u64,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for ToastHost {
    type Init = ();
    type Input = ToastMsg;
    type Output = ();

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_spacing: 6,
            set_halign: gtk::Align::Start,
            set_valign: gtk::Align::End,
            set_margin_start: 18,
            set_margin_bottom: 18,
            #[local_ref]
            toasts_widget -> gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_spacing: 6,
            },
        }
    }

    fn init(
        _: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let toasts: FactoryVecDeque<ToastRow> = FactoryVecDeque::builder()
            .launch(gtk::Box::new(gtk::Orientation::Vertical, 6))
            .forward(sender.input_sender(), |out| match out {
                ToastRowOut::Finished(id) => ToastMsg::Finished(id),
            });
        let toasts_widget = toasts.widget().clone();
        let model = ToastHost { toasts, next_id: 0 };
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            ToastMsg::Show(text) => {
                let active: Vec<usize> = self
                    .toasts
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.is_active())
                    .map(|(index, _)| index)
                    .collect();
                // 新提示会再占一个名额；先把最老的若干条送入退场。
                let excess = (active.len() + 1).saturating_sub(MAX_TOASTS);
                for index in active.into_iter().take(excess) {
                    self.toasts.send(index, ToastRowMsg::Dismiss);
                }
                let id = self.next_id;
                self.next_id += 1;
                let index = self.toasts.guard().push_back((id, text));
                self.toasts.send(index.current_index(), ToastRowMsg::Start);
            }
            ToastMsg::Finished(id) => {
                let index = self.toasts.iter().position(|row| row.id == id);
                if let Some(index) = index {
                    self.toasts.guard().remove(index);
                }
            }
        }
    }
}

/// 单条提示的阶段；互斥状态放在一个枚举里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastPhase {
    /// 还没映射，等待进场。
    Entering,
    /// 已展开显示。
    Visible,
    /// 正在退场。
    Exiting,
    /// 已经结束，等待父组件移除。
    Finished,
}

pub(crate) struct ToastRow {
    id: u64,
    text: String,
    phase: ToastPhase,
}

impl ToastRow {
    fn is_active(&self) -> bool {
        !matches!(self.phase, ToastPhase::Exiting | ToastPhase::Finished)
    }

    fn transition_ms(&self) -> u32 {
        match self.phase {
            ToastPhase::Entering | ToastPhase::Visible => ENTER_MS,
            ToastPhase::Exiting | ToastPhase::Finished => EXIT_MS,
        }
    }
}

/// 单条提示发出的消息。
#[derive(Debug)]
pub(crate) enum ToastRowMsg {
    Start,
    Mapped,
    Dismiss,
    Exited,
}

#[derive(Debug)]
pub(crate) enum ToastRowOut {
    Finished(u64),
}

#[derive(Debug)]
pub(crate) enum ToastRowCmd {
    Timeout,
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for ToastRow {
    type Init = (u64, String);
    type Input = ToastRowMsg;
    type Output = ToastRowOut;
    type CommandOutput = ToastRowCmd;
    type ParentWidget = gtk::Box;
    type Index = DynamicIndex;

    view! {
        root = gtk::Revealer {
            set_transition_type: gtk::RevealerTransitionType::FadeSlideUp,
            set_halign: gtk::Align::Start,
            #[watch]
            set_transition_duration: self.transition_ms(),
            #[watch]
            set_reveal_child: self.phase == ToastPhase::Visible,

            connect_map[sender] => move |_| {
                let _ = sender.input_sender().send(ToastRowMsg::Mapped);
            },

            connect_child_revealed_notify[sender] => move |revealer| {
                if !revealer.is_child_revealed() {
                    let _ = sender.input_sender().send(ToastRowMsg::Exited);
                }
            },

            #[wrap(Some)]
            set_child = &gtk::Label {
                set_label: &self.text,
                add_css_class: "card",
                add_css_class: "dmcl-toast",
                // 只占一行，超出宽度用省略号；`max_width_chars` 同时限制胶囊的自然宽度。
                set_wrap: false,
                set_lines: 1,
                set_ellipsize: gtk::pango::EllipsizeMode::End,
                set_max_width_chars: 48,
                set_xalign: 0.0,
                set_halign: gtk::Align::Start,
            },
        }
    }

    fn init_model(
        (id, text): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        Self {
            id,
            text,
            phase: ToastPhase::Entering,
        }
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            ToastRowMsg::Start => {
                if self.phase == ToastPhase::Entering {
                    sender.oneshot_command(async {
                        tokio::time::sleep(Duration::from_secs(TOAST_SECONDS)).await;
                        ToastRowCmd::Timeout
                    });
                }
            }
            ToastRowMsg::Mapped => {
                if self.phase == ToastPhase::Entering {
                    self.phase = ToastPhase::Visible;
                }
            }
            ToastRowMsg::Dismiss => match self.phase {
                ToastPhase::Entering => {
                    // 父层不可见时不会映射，也没有退场动画，直接结束。
                    self.phase = ToastPhase::Finished;
                    let _ = sender.output(ToastRowOut::Finished(self.id));
                }
                ToastPhase::Visible => self.phase = ToastPhase::Exiting,
                ToastPhase::Exiting | ToastPhase::Finished => {}
            },
            ToastRowMsg::Exited => {
                if self.phase == ToastPhase::Exiting {
                    self.phase = ToastPhase::Finished;
                    let _ = sender.output(ToastRowOut::Finished(self.id));
                }
            }
        }
    }

    fn update_cmd(&mut self, message: Self::CommandOutput, sender: FactorySender<Self>) {
        match message {
            ToastRowCmd::Timeout => match self.phase {
                ToastPhase::Entering => {
                    // 父层一直不可见时不会映射，也就没有退场动画，直接移除。
                    self.phase = ToastPhase::Finished;
                    let _ = sender.output(ToastRowOut::Finished(self.id));
                }
                ToastPhase::Visible => self.phase = ToastPhase::Exiting,
                ToastPhase::Exiting | ToastPhase::Finished => {}
            },
        }
    }
}
