//! 微软设备代码登录窗口与流程，账户页和主页启动重试共用。

use std::rc::Rc;

use dmcl_account::{DeviceCodeLogin, DeviceCodePresenter, DeviceCodePrompt, device_code_login};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::{self, gio};
use relm4::prelude::*;

use crate::app::Shell;
use crate::dialog_content;
use dmcl_config::KeyringTokenStore;

/// 交互登录结束后怎么处理结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoginPurpose {
    /// 新增账户。
    Add,
    /// 覆盖已有账户记录 id 的凭据与配置。
    Relogin(String),
}

impl LoginPurpose {
    fn title(&self) -> &'static str {
        match self {
            Self::Add => "登录 Microsoft 账户",
            Self::Relogin(_) => "重新登录 Microsoft 账户",
        }
    }
}

/// 登录窗口发回页面组件的消息。
#[derive(Debug)]
pub(crate) enum LoginMsg {
    /// 设备代码就绪，展示给用户。
    Prompt {
        generation: u64,
        prompt: DeviceCodePrompt,
    },
    /// 设备代码登录结束；页面先调用 [`MicrosoftLogin::finish`] 取回目的与结果。
    Done {
        generation: u64,
        result: Result<DeviceCodeLogin, String>,
    },
    /// 登录提示框被用户关掉了。
    Closed { generation: u64 },
}

/// 登录窗口与后台设备代码登录任务。
pub(crate) struct MicrosoftLogin {
    dialog: Option<Controller<LoginDialog>>,
    generation: u64,
    purpose: Option<LoginPurpose>,
}

impl MicrosoftLogin {
    pub(crate) fn new() -> Self {
        Self {
            dialog: None,
            generation: 0,
            purpose: None,
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.purpose.is_some()
    }

    /// 打开登录窗口并在后台请求设备代码；提示和结果都通过 `wrap` 发回调用方组件。
    pub(crate) fn start<M>(
        &mut self,
        shell: &Rc<Shell>,
        purpose: LoginPurpose,
        sender: relm4::Sender<M>,
        wrap: fn(LoginMsg) -> M,
    ) where
        M: Send + 'static,
    {
        if self.is_active() {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let init = LoginDialogInit {
            generation,
            title: purpose.title(),
            shell: Rc::clone(shell),
        };
        let dialog = LoginDialog::builder().launch(init).forward(&sender, wrap);
        let _ = dialog.sender().send(LoginDialogMsg::Start);
        self.dialog = Some(dialog);
        self.purpose = Some(purpose);
    }

    /// 更新设备代码提示内容；过期代际的提示直接丢弃。
    pub(crate) fn prompt(&mut self, generation: u64, prompt: &DeviceCodePrompt) {
        if generation != self.generation {
            return;
        }
        let Some(dialog) = &self.dialog else {
            return;
        };
        let _ = dialog.sender().send(LoginDialogMsg::SetPrompt {
            generation,
            prompt: prompt.clone(),
        });
    }

    /// 结束本次登录：关闭窗口并取回目的与结果；过期代际返回 `None`。
    pub(crate) fn finish(
        &mut self,
        generation: u64,
        result: Result<DeviceCodeLogin, String>,
    ) -> Option<(LoginPurpose, Result<DeviceCodeLogin, String>)> {
        if generation != self.generation {
            return None;
        }
        let purpose = self.purpose.take()?;
        // 关窗会触发 Closed 消息；先递增代际让它被当作过期消息忽略。
        self.generation = self.generation.wrapping_add(1);
        if let Some(dialog) = self.dialog.take() {
            dialog.widget().close();
        }
        Some((purpose, result))
    }

    /// 用户关掉了提示框：中止后台登录并清空状态；返回是否确实取消了进行中的登录。
    pub(crate) fn closed(&mut self, generation: u64) -> bool {
        if generation != self.generation || self.dialog.take().is_none() {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        self.purpose = None;
        true
    }
}

impl Drop for MicrosoftLogin {
    fn drop(&mut self) {
        if let Some(dialog) = self.dialog.take() {
            dialog.widget().close();
        }
    }
}

struct LoginDialogInit {
    generation: u64,
    title: &'static str,
    shell: Rc<Shell>,
}

#[derive(Debug)]
enum LoginDialogMsg {
    Start,
    SetPrompt {
        generation: u64,
        prompt: DeviceCodePrompt,
    },
    CopyCode,
    OpenVerification,
    Closed,
}

#[derive(Debug)]
enum LoginDialogCmd {
    Prompt {
        generation: u64,
        prompt: DeviceCodePrompt,
    },
    /// 浏览器授权完成，进入换取 Minecraft 会话的等待阶段。
    Authorized { generation: u64 },
    Done {
        generation: u64,
        result: Result<DeviceCodeLogin, String>,
    },
}

enum LoginDialogState {
    Loading,
    Prompt { prompt: DeviceCodePrompt },
    Authorized,
}

struct LoginDialog {
    generation: u64,
    title: &'static str,
    shell: Rc<Shell>,
    state: LoginDialogState,
}

impl LoginDialog {
    fn page_name(&self) -> &'static str {
        match self.state {
            LoginDialogState::Loading => "loading",
            LoginDialogState::Prompt { .. } => "prompt",
            LoginDialogState::Authorized => "authorized",
        }
    }

    fn prompt(&self) -> Option<&DeviceCodePrompt> {
        match &self.state {
            LoginDialogState::Prompt { prompt } => Some(prompt),
            _ => None,
        }
    }

    fn verification_uri(&self) -> &str {
        self.prompt().map_or("", |prompt| &prompt.verification_uri)
    }

    fn user_code(&self) -> &str {
        self.prompt().map_or("", |prompt| &prompt.user_code)
    }

    fn expires_text(&self) -> String {
        self.prompt().map_or_else(String::new, |prompt| {
            format!(
                "代码 {} 秒内有效，登录完成后会自动继续。",
                prompt.expires_in
            )
        })
    }
}

#[relm4::component]
impl Component for LoginDialog {
    type Init = LoginDialogInit;
    type Input = LoginDialogMsg;
    type Output = LoginMsg;
    type CommandOutput = LoginDialogCmd;

    view! {
        adw::Dialog {
            set_title: model.title,
            set_content_width: 420,
            // 内容从加载提示换成设备代码后高度会变化，让窗口跟着内容走，
            // 不要留下固定高度带来的空白。
            set_follows_content_size: true,

            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(LoginDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &dialog_content(12) {
                    set_valign: gtk::Align::Center,

                    gtk::Stack {
                        set_hhomogeneous: false,
                        set_vhomogeneous: false,

                        add_named[Some("loading")] = &gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 12,

                            adw::Spinner {
                                set_halign: gtk::Align::Center,
                            },

                            gtk::Label {
                                set_label: "正在获取登录代码…",
                                add_css_class: "dim-label",
                            },
                        },

                        add_named[Some("prompt")] = &gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 12,

                            gtk::Label {
                                set_label: "代码已自动复制到剪贴板，请在浏览器打开下面的验证页面并粘贴。",
                                set_justify: gtk::Justification::Center,
                                set_wrap: true,
                            },

                            gtk::Label {
                                #[watch]
                                set_label: model.verification_uri(),
                                set_justify: gtk::Justification::Center,
                                set_selectable: true,
                                set_wrap: true,
                                add_css_class: "dim-label",
                            },

                            gtk::Label {
                                #[watch]
                                set_label: model.user_code(),
                                set_selectable: true,
                                add_css_class: "title-1",
                                add_css_class: "monospace",
                            },

                            gtk::Label {
                                #[watch]
                                set_label: &model.expires_text(),
                                set_justify: gtk::Justification::Center,
                                set_wrap: true,
                                add_css_class: "caption",
                                add_css_class: "dim-label",
                            },

                            gtk::Box {
                                set_orientation: gtk::Orientation::Horizontal,
                                set_spacing: 8,
                                set_halign: gtk::Align::Center,

                                gtk::Button::with_label("复制代码") {
                                    add_css_class: "pill",
                                    connect_clicked[sender] => move |_| {
                                        sender.input(LoginDialogMsg::CopyCode);
                                    },
                                },

                                gtk::Button::with_label("打开验证页面") {
                                    add_css_class: "pill",
                                    add_css_class: "suggested-action",
                                    connect_clicked[sender] => move |_| {
                                        sender.input(LoginDialogMsg::OpenVerification);
                                    },
                                },
                            },

                            gtk::Box {
                                set_orientation: gtk::Orientation::Horizontal,
                                set_spacing: 8,
                                set_halign: gtk::Align::Center,

                                adw::Spinner {},

                                gtk::Label {
                                    set_label: "正在等待浏览器完成授权…",
                                    add_css_class: "dim-label",
                                },
                            },
                        },

                        add_named[Some("authorized")] = &gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 12,

                            adw::Spinner {
                                set_halign: gtk::Align::Center,
                            },

                            gtk::Label {
                                set_label: "已完成浏览器授权，正在获取 Minecraft 账户信息…",
                                set_justify: gtk::Justification::Center,
                                set_wrap: true,
                            },

                            gtk::Label {
                                set_label: "请稍候，这可能需要一些时间。",
                                set_justify: gtk::Justification::Center,
                                set_wrap: true,
                                add_css_class: "caption",
                                add_css_class: "dim-label",
                            },
                        },

                        // 放在 add_named 之后：初始化时页面已经存在。
                        #[watch]
                        set_visible_child_name: model.page_name(),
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
        let LoginDialogInit {
            generation,
            title,
            shell,
        } = init;
        let model = Self {
            generation,
            title,
            shell,
            state: LoginDialogState::Loading,
        };
        let widgets = view_output!();
        let parent = relm4::main_adw_application().active_window();
        root.present(parent.as_ref());
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            LoginDialogMsg::Start => {
                let generation = self.generation;
                sender.command(move |out, shutdown| async move {
                    let presenter = CommandPresenter {
                        output: out.clone(),
                        generation,
                    };
                    shutdown
                        .register(async move {
                            let result = async {
                                KeyringTokenStore::ensure_available().await?;
                                device_code_login(&presenter).await
                            }
                            .await
                            .map_err(|err| format!("{err:#}"));
                            let _ = out.send(LoginDialogCmd::Done { generation, result });
                        })
                        .drop_on_shutdown()
                        .await;
                });
            }
            LoginDialogMsg::SetPrompt { generation, prompt } => {
                if generation != self.generation {
                    return;
                }
                let first_prompt = matches!(self.state, LoginDialogState::Loading);
                if first_prompt {
                    // 展示时自动复制一次，提示文案里已经说明。
                    let _ = copy_to_clipboard(&prompt.user_code);
                }
                self.state = LoginDialogState::Prompt { prompt };
            }
            LoginDialogMsg::CopyCode => {
                if let LoginDialogState::Prompt { prompt } = &self.state
                    && copy_to_clipboard(&prompt.user_code)
                {
                    self.shell.global_toast("已复制到剪贴板");
                }
            }
            LoginDialogMsg::OpenVerification => {
                if let LoginDialogState::Prompt { prompt } = &self.state {
                    let launcher = gtk::UriLauncher::new(&prompt.verification_uri);
                    launcher.launch(
                        relm4::main_adw_application().active_window().as_ref(),
                        None::<&gio::Cancellable>,
                        |_| {},
                    );
                }
            }
            LoginDialogMsg::Closed => {
                let _ = sender.output(LoginMsg::Closed {
                    generation: self.generation,
                });
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            LoginDialogCmd::Prompt { generation, prompt } => {
                if generation == self.generation {
                    let _ = sender.output(LoginMsg::Prompt { generation, prompt });
                }
            }
            LoginDialogCmd::Authorized { generation } => {
                if generation == self.generation {
                    self.state = LoginDialogState::Authorized;
                }
            }
            LoginDialogCmd::Done { generation, result } => {
                if generation == self.generation {
                    let _ = sender.output(LoginMsg::Done { generation, result });
                }
            }
        }
    }
}

/// 把后台设备代码登录的提示事件转成窗口命令。
struct CommandPresenter {
    output: relm4::Sender<LoginDialogCmd>,
    generation: u64,
}

impl DeviceCodePresenter for CommandPresenter {
    fn present(&self, prompt: &DeviceCodePrompt) {
        let _ = self.output.send(LoginDialogCmd::Prompt {
            generation: self.generation,
            prompt: prompt.clone(),
        });
    }

    fn authorized(&self) {
        let _ = self.output.send(LoginDialogCmd::Authorized {
            generation: self.generation,
        });
    }
}

/// 把设备代码写入剪贴板；没有可用显示服务时返回 `false`。
fn copy_to_clipboard(code: &str) -> bool {
    let Some(display) = gtk::gdk::Display::default() else {
        return false;
    };
    display.clipboard().set_text(code);
    true
}
