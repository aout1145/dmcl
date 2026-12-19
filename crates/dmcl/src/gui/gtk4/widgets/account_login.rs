//! 微软设备代码登录窗口与流程，账户页和主页启动重试共用。

use std::rc::Rc;

use dmcl_account::{DeviceCodeLogin, DeviceCodePresenter, DeviceCodePrompt, device_code_login};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;

use crate::config::KeyringTokenStore;
use crate::gui::gtk4::app::Shell;
use crate::gui::gtk4::{DIALOG_HORIZONTAL_PADDING, DIALOG_VERTICAL_PADDING};

/// 交互登录结束后怎么处理结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LoginPurpose {
    /// 新增账户。
    Add,
    /// 覆盖已有账户键的凭据与配置。
    Relogin(String),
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
    dialog: Option<adw::Dialog>,
    content: Option<adw::ToolbarView>,
    shell: Option<Rc<Shell>>,
    task: Option<tokio::task::JoinHandle<()>>,
    generation: u64,
    purpose: Option<LoginPurpose>,
}

impl MicrosoftLogin {
    pub(crate) fn new() -> Self {
        Self {
            dialog: None,
            content: None,
            shell: None,
            task: None,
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
        let title = match &purpose {
            LoginPurpose::Add => "登录 Microsoft 账户",
            LoginPurpose::Relogin(_) => "重新登录 Microsoft 账户",
        };

        let dialog = adw::Dialog::new();
        dialog.set_title(title);
        dialog.set_content_width(420);
        // 内容从加载提示换成设备代码后高度会变化，让窗口跟着内容走，
        // 不要留下固定高度带来的空白。
        dialog.set_follows_content_size(true);

        relm4::view! {
            toolbar = adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 12,
                    set_valign: gtk::Align::Center,
                    set_margin_top: DIALOG_VERTICAL_PADDING,
                    set_margin_bottom: DIALOG_VERTICAL_PADDING,
                    set_margin_start: DIALOG_HORIZONTAL_PADDING,
                    set_margin_end: DIALOG_HORIZONTAL_PADDING,

                    adw::Spinner {
                        set_halign: gtk::Align::Center,
                    },

                    gtk::Label {
                        set_label: "正在获取登录代码…",
                        add_css_class: "dim-label",
                    },
                },
            }
        }

        dialog.set_child(Some(&toolbar));
        let closed_sender = sender.clone();
        dialog.connect_closed(move |_| {
            let _ = closed_sender.send(wrap(LoginMsg::Closed { generation }));
        });
        self.dialog = Some(dialog.clone());
        self.content = Some(toolbar);
        self.shell = Some(shell.clone());
        self.purpose = Some(purpose);

        let parent = relm4::main_adw_application().active_window();
        dialog.present(parent.as_ref());

        let presenter = GuiPresenter {
            sender: sender.clone(),
            wrap,
            generation,
        };
        let task = relm4::spawn(async move {
            let result = async {
                KeyringTokenStore::ensure_available().await?;
                device_code_login(&presenter).await
            }
            .await
            .map_err(|err| format!("{err:#}"));
            let _ = sender.send(wrap(LoginMsg::Done { generation, result }));
        });
        self.task = Some(task);
    }

    /// 更新设备代码提示内容；过期代际的提示直接丢弃。
    pub(crate) fn prompt(&mut self, generation: u64, prompt: &DeviceCodePrompt) {
        if generation != self.generation {
            return;
        }
        let (Some(content), Some(shell)) = (&self.content, &self.shell) else {
            return;
        };
        content.set_content(Some(&prompt_content(prompt, shell.clone())));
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
        self.task = None;
        self.content = None;
        self.shell = None;
        // 关窗会触发 Closed 消息；先递增代际让它被当作过期消息忽略。
        self.generation = self.generation.wrapping_add(1);
        if let Some(dialog) = self.dialog.take() {
            dialog.close();
        }
        Some((purpose, result))
    }

    /// 用户关掉了提示框：中止后台登录并清空状态；返回是否确实取消了进行中的登录。
    pub(crate) fn closed(&mut self, generation: u64) -> bool {
        if generation != self.generation || self.dialog.take().is_none() {
            return false;
        }
        self.generation = self.generation.wrapping_add(1);
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.content = None;
        self.shell = None;
        self.purpose = None;
        true
    }
}

impl Drop for MicrosoftLogin {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if let Some(dialog) = self.dialog.take() {
            dialog.close();
        }
    }
}

/// 设备代码说明页：所有文字居中，底部是复制与打开按钮。
///
/// 展示时自动复制一次设备代码，并在提示文案里说明；手动再点「复制代码」会重新复制
/// 并通过应用级 toast 给出反馈。
fn prompt_content(prompt: &DeviceCodePrompt, shell: Rc<Shell>) -> gtk::Box {
    let uri = prompt.verification_uri.clone();
    let user_code = prompt.user_code.clone();
    let open_uri = prompt.verification_uri.clone();
    let copy_code = prompt.user_code.clone();
    let expires = format!(
        "代码 {} 秒内有效，登录完成后会自动继续。",
        prompt.expires_in
    );

    relm4::view! {
        content = gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_spacing: 12,
            set_valign: gtk::Align::Center,
            set_margin_top: DIALOG_VERTICAL_PADDING,
            set_margin_bottom: DIALOG_VERTICAL_PADDING,
            set_margin_start: DIALOG_HORIZONTAL_PADDING,
            set_margin_end: DIALOG_HORIZONTAL_PADDING,

            gtk::Label {
                set_label: "代码已自动复制到剪贴板，请在浏览器打开下面的验证页面并粘贴。",
                set_justify: gtk::Justification::Center,
                set_wrap: true,
            },

            gtk::Label {
                set_label: &uri,
                set_justify: gtk::Justification::Center,
                set_selectable: true,
                set_wrap: true,
                add_css_class: "dim-label",
            },

            gtk::Label {
                set_label: &user_code,
                set_selectable: true,
                add_css_class: "title-1",
                add_css_class: "monospace",
            },

            gtk::Label {
                set_label: &expires,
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
                    connect_clicked[copy_code, shell] => move |_| {
                        if copy_to_clipboard(&copy_code) {
                            shell.global_toast("已复制到剪贴板");
                        }
                    },
                },

                gtk::Button::with_label("打开验证页面") {
                    add_css_class: "pill",
                    add_css_class: "suggested-action",
                    connect_clicked[open_uri] => move |_| {
                        let launcher = gtk::UriLauncher::new(&open_uri);
                        launcher.launch(
                            relm4::main_adw_application().active_window().as_ref(),
                            None::<&gtk::gio::Cancellable>,
                            |_| {},
                        );
                    },
                },
            },
        }
    }

    copy_to_clipboard(&prompt.user_code);
    content
}

/// 把设备代码写入剪贴板；没有可用显示服务时返回 `false`。
fn copy_to_clipboard(code: &str) -> bool {
    let Some(display) = gtk::gdk::Display::default() else {
        return false;
    };
    display.clipboard().set_text(code);
    true
}

/// 把设备代码交给主线程上的页面组件。
struct GuiPresenter<M> {
    sender: relm4::Sender<M>,
    wrap: fn(LoginMsg) -> M,
    generation: u64,
}

impl<M: Send + 'static> DeviceCodePresenter for GuiPresenter<M> {
    fn present(&self, prompt: &DeviceCodePrompt) {
        let _ = self.sender.send((self.wrap)(LoginMsg::Prompt {
            generation: self.generation,
            prompt: prompt.clone(),
        }));
    }
}
