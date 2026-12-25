//! 添加离线账户的模态对话框组件。
//!
//! 对话框只收集玩家名；账户页生成离线 uuid 与账户记录 id。输入状态与提交校验属于
//! 这个对话框本身，直接放在同一模块里并做纯逻辑单测。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

/// 添加离线账户对话框的状态：只收集玩家名，内部键由页面按重名规则生成。
#[derive(Debug)]
pub(super) struct OfflineAccountState {
    username: String,
}

impl OfflineAccountState {
    pub(super) fn new() -> Self {
        Self {
            username: String::new(),
        }
    }

    pub(super) fn username(&self) -> &str {
        &self.username
    }

    pub(super) fn set_username(&mut self, text: String) {
        self.username = text;
    }

    /// 确认按钮可用性由当前输入派生。
    pub(super) fn can_submit(&self) -> bool {
        !self.username.trim().is_empty()
    }

    /// 提交时返回去掉首尾空白的玩家名；空白输入不产生保存。
    pub(super) fn submit(&self) -> Option<String> {
        let trimmed = self.username.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }
}

/// 对话框的输出：保存时带回玩家名，关闭时通知父页面释放控制器。
#[derive(Debug)]
pub(super) enum OfflineDialogOut {
    Save(String),
    Closed,
}

#[derive(Debug)]
pub(super) enum OfflineDialogMsg {
    NameChanged(String),
    Submit,
    Cancel,
    Closed,
}

pub(super) struct OfflineDialog {
    state: OfflineAccountState,
}

#[relm4::component(pub(super))]
impl Component for OfflineDialog {
    type Init = ();
    type Input = OfflineDialogMsg;
    type Output = OfflineDialogOut;
    type CommandOutput = ();

    view! {
        adw::Dialog {
            set_title: "添加离线账户",
            set_content_width: 360,
            set_content_height: 220,
            connect_closed[sender] => move |_| {
                sender.input(OfflineDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    set_show_start_title_buttons: false,
                    set_show_end_title_buttons: false,

                    pack_start = &gtk::Button::with_label("取消") {
                        connect_clicked[sender] => move |_| {
                            sender.input(OfflineDialogMsg::Cancel);
                        },
                    },

                    pack_end = &gtk::Button::with_label("添加") {
                        add_css_class: "suggested-action",
                        #[watch]
                        set_sensitive: model.state.can_submit(),
                        connect_clicked[sender] => move |_| {
                            sender.input(OfflineDialogMsg::Submit);
                        },
                    },
                },

                #[wrap(Some)]
                set_content = &adw::PreferencesPage {
                    add = &adw::PreferencesGroup {
                        #[name(name_row)]
                        add = &adw::EntryRow {
                            set_title: "玩家名",
                            #[track = "model.state.username() != name_row.text().as_str()"]
                            #[block_signal(name_handler)]
                            set_text: model.state.username(),

                            connect_changed[sender] => move |row| {
                                sender.input(OfflineDialogMsg::NameChanged(row.text().to_string()));
                            } @name_handler,

                            connect_apply[sender] => move |_| {
                                sender.input(OfflineDialogMsg::Submit);
                            },
                        },
                    },
                },
            },
        }
    }

    fn init(
        _init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let model = Self {
            state: OfflineAccountState::new(),
        };
        let widgets = view_output!();

        let parent = relm4::main_adw_application().active_window();
        glib::idle_add_local_once(move || {
            root.present(parent.as_ref());
        });

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            OfflineDialogMsg::NameChanged(text) => self.state.set_username(text),
            OfflineDialogMsg::Submit => {
                if let Some(username) = self.state.submit() {
                    let _ = sender.output(OfflineDialogOut::Save(username));
                    let _ = root.close();
                }
            }
            OfflineDialogMsg::Cancel => {
                let _ = root.close();
            }
            OfflineDialogMsg::Closed => {
                let _ = sender.output(OfflineDialogOut::Closed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OfflineAccountState;

    #[test]
    fn empty_or_whitespace_input_cannot_submit() {
        let mut state = OfflineAccountState::new();
        assert!(!state.can_submit());
        assert_eq!(state.submit(), None);

        state.set_username("   \t".to_string());
        assert!(!state.can_submit());
        assert_eq!(state.submit(), None);
    }

    #[test]
    fn submit_trims_the_username_without_rewriting_the_input() {
        let mut state = OfflineAccountState::new();
        state.set_username("  Steve  ".to_string());
        assert!(state.can_submit());
        assert_eq!(state.username(), "  Steve  ");
        assert_eq!(state.submit().as_deref(), Some("Steve"));
    }
}
