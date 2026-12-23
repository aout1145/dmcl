//! 首次启动的设置向导。
//!
//! 配置文件不存在时由根组件启动，依次完成账户、Minecraft 目录和版本隔离。
//! 账户页与目录页直接复用首选项里的组件；向导只负责步骤、完成条件和保存。

use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::config::Config;
use crate::gui::gtk4::pages::settings::{AccountPage, DirectoryPage};
use crate::gui::gtk4::set_dialog_bottom_margins;

use super::{ConfigRef, Shell, config_store, main_window};

/// 向导的三步。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SetupStep {
    Account,
    Directory,
    Game,
}

impl SetupStep {
    fn next(self) -> Option<Self> {
        match self {
            Self::Account => Some(Self::Directory),
            Self::Directory => Some(Self::Game),
            Self::Game => None,
        }
    }

    fn previous(self) -> Option<Self> {
        match self {
            Self::Account => None,
            Self::Directory => Some(Self::Account),
            Self::Game => Some(Self::Directory),
        }
    }

    /// 在内容 `GtkStack` 里的子页名字。
    fn stack_name(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Directory => "directory",
            Self::Game => "game",
        }
    }
}

/// 向导当前的生命周期阶段；保存中与关闭中互斥。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SetupPhase {
    Editing,
    Saving,
    Closing,
}

/// 完成向导前还缺什么；`None` 表示三步都已完成。
fn finish_block_reason(config: &Config) -> Option<&'static str> {
    let account = config
        .launch
        .account
        .as_deref()
        .is_some_and(|name| config.accounts.contains_key(name));
    if !account {
        return Some("请先在「账户」中添加账户，并选择一个默认账户。");
    }
    if config.default_root_path().is_err() {
        return Some("请选择一个有效的 Minecraft 目录。");
    }
    None
}

/// 账户步骤使用的默认账户是否有效。
fn has_default_account(config: &Config) -> bool {
    config
        .launch
        .account
        .as_deref()
        .is_some_and(|name| config.accounts.contains_key(name))
}

/// 向导发出的结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SetupOut {
    /// 三步都完成，配置已保存。
    Finished,
    /// 用户确认跳过，配置已保存。
    Skipped,
    /// 对话框已经完全关闭，控制器可以丢弃了。
    Closed,
}

/// 向导收到的消息。
#[derive(Debug)]
pub(crate) enum SetupMsg {
    /// 共享配置变了：刷新完成条件和版本隔离开关。
    ConfigChanged,
    Next,
    Back,
    /// 打开「确认跳过」的对话框。
    Skip,
    /// 确认跳过。
    SkipConfirmed,
    VersionIsolationChanged(bool),
    /// 对话框已完全关闭。
    Closed,
}

/// 向导的异步命令结果。
#[derive(Debug)]
pub(crate) enum SetupCmd {
    /// 整份配置落盘结束。
    Saved {
        output: SetupOut,
        result: Result<(), String>,
    },
    /// 修改版本隔离后的落盘结果。
    VersionIsolationSaved {
        generation: u64,
        result: Result<(), String>,
    },
}

pub(crate) struct SetupWizard {
    config: ConfigRef,
    step: SetupStep,
    phase: SetupPhase,
    /// 账户步骤是否已经选了有效账户。
    account_ready: bool,
    /// 完成前还缺什么；`None` 表示可以完成。
    finish_hint: Option<&'static str>,
    /// 最近一次落盘失败，直到用户再次操作才清除。
    error: Option<String>,
    version_isolation: bool,
    /// 版本隔离写入的请求标识，丢弃过期的失败结果。
    settings_generation: u64,
    /// 账户与目录页面直接复用首选项里的组件。
    _account: Controller<AccountPage>,
    _directory: Controller<DirectoryPage>,
}

#[relm4::component(pub(crate))]
impl Component for SetupWizard {
    type Init = (adw::ApplicationWindow, Rc<Shell>);
    type Input = SetupMsg;
    type Output = SetupOut;
    type CommandOutput = SetupCmd;

    view! {
        adw::Dialog {
            set_title: "设置向导",
            // 对话框不能拖动改尺寸；主窗口更小时会自动缩小。
            set_content_width: 640,
            set_content_height: 600,
            // 关闭按钮与 Esc 都不能绕过「跳过」确认；保存成功进入 Closing 后才放开。
            #[watch]
            set_can_close: model.phase == SetupPhase::Closing,

            // `can-close=false` 时，Esc 等关闭尝试也走「跳过」确认。
            connect_close_attempt[sender] => move |_| {
                let _ = sender.input_sender().send(SetupMsg::Skip);
            },

            // 完全关闭后再让根组件丢弃控制器，避免关闭动画期间还点到旧按钮。
            connect_closed[sender] => move |_| {
                let _ = sender.input_sender().send(SetupMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    set_show_start_title_buttons: false,
                    set_show_end_title_buttons: false,
                },

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,

                    gtk::Stack {
                        set_vexpand: true,
                        // 按子页顺序自动决定左滑 / 右滑方向。
                        set_transition_type: gtk::StackTransitionType::SlideLeftRight,

                        add_named[Some("account")] = &gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_vexpand: true,
                            #[local_ref]
                            account_widget -> adw::PreferencesPage {
                                set_vexpand: true,
                            },
                        },

                        add_named[Some("directory")] = &gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_vexpand: true,
                            #[local_ref]
                            directory_widget -> adw::PreferencesPage {
                                set_vexpand: true,
                            },
                        },

                        add_named[Some("game")] = &adw::PreferencesPage {
                            add = &adw::PreferencesGroup {
                                set_title: "游戏设置",
                                set_description: Some("这些设置以后可以在首选项里修改。"),

                                #[name(version_isolation_row)]
                                add = &adw::SwitchRow {
                                    set_title: "版本隔离",
                                    set_subtitle: "每个版本使用独立的游戏目录；关闭后共用 Minecraft 根目录",
                                    #[track = "model.version_isolation != version_isolation_row.is_active()"]
                                    #[block_signal(version_isolation_handler)]
                                    set_active: model.version_isolation,
                                    connect_active_notify[sender] => move |row| {
                                        sender.input(SetupMsg::VersionIsolationChanged(row.is_active()));
                                    } @version_isolation_handler,
                                },
                            },
                        },

                        // 放在 add_named 之后：初始化时页面已经存在。
                        #[watch]
                        set_visible_child_name: model.step.stack_name(),
                    },
                },

                add_bottom_bar: bottom_bar = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_spacing: 6,
                    set_margin_top: 6,

                    gtk::Label {
                        #[watch]
                        set_visible: model.error.is_some(),
                        #[watch]
                        set_label: model.error.as_deref().unwrap_or(""),
                        set_xalign: 0.0,
                        set_wrap: true,
                        add_css_class: "caption",
                        add_css_class: "error",
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 6,

                        gtk::Button::with_label("跳过") {
                            add_css_class: "flat",
                            #[watch]
                            set_visible: model.step != SetupStep::Game,
                            #[watch]
                            set_sensitive: model.phase == SetupPhase::Editing,
                            connect_clicked[sender] => move |_| sender.input(SetupMsg::Skip),
                        },

                        gtk::Box {
                            set_hexpand: true,
                        },

                        gtk::Button::with_label("返回") {
                            add_css_class: "flat",
                            #[watch]
                            set_visible: model.step.previous().is_some(),
                            #[watch]
                            set_sensitive: model.phase == SetupPhase::Editing,
                            connect_clicked[sender] => move |_| sender.input(SetupMsg::Back),
                        },

                        gtk::Button::with_label("下一步") {
                            add_css_class: "suggested-action",
                            #[watch]
                            set_label: if model.step == SetupStep::Game { "完成" } else { "下一步" },
                            #[watch]
                            set_sensitive: model.phase == SetupPhase::Editing && model.can_advance(),
                            connect_clicked[sender] => move |_| sender.input(SetupMsg::Next),
                        },
                    },
                },
            },
        }
    }

    fn init(
        (window, shell): Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let config = config_store::store().config();

        // 账户页与目录页都是现成的组件，直接作为向导的两步。
        let account = AccountPage::builder().launch(shell.clone()).detach();
        let directory = DirectoryPage::builder().launch(shell).detach();

        let (version_isolation, account_ready, finish_hint) = {
            let config = config.read();
            (
                config.launch.version_isolation,
                has_default_account(&config),
                finish_block_reason(&config),
            )
        };
        let account_widget = account.widget().clone();
        let directory_widget = directory.widget().clone();

        let model = SetupWizard {
            config,
            step: SetupStep::Account,
            phase: SetupPhase::Editing,
            account_ready,
            finish_hint,
            error: None,
            version_isolation,
            settings_generation: 0,
            _account: account,
            _directory: directory,
        };
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.bottom_bar);

        // 主窗口和别的启动期提示都先显示，再把模态向导叠上来。
        glib::idle_add_local_once(move || root.present(Some(&window)));

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            SetupMsg::ConfigChanged => self.reload(),
            SetupMsg::Next => {
                if self.phase != SetupPhase::Editing {
                    return;
                }
                if self.step == SetupStep::Game {
                    self.finish(&sender);
                    return;
                }
                if self.can_advance() {
                    self.error = None;
                    let next = self.step.next().expect("前面已经排除了最后一步");
                    self.step = next;
                }
            }
            SetupMsg::Back => {
                if self.phase != SetupPhase::Editing {
                    return;
                }
                self.error = None;
                if let Some(previous) = self.step.previous() {
                    self.step = previous;
                }
            }
            SetupMsg::Skip => {
                if self.phase == SetupPhase::Editing {
                    self.confirm_skip(&sender);
                }
            }
            SetupMsg::SkipConfirmed => {
                if self.phase == SetupPhase::Editing {
                    self.save(&sender, SetupOut::Skipped);
                }
            }
            SetupMsg::VersionIsolationChanged(value) => {
                if self.phase != SetupPhase::Editing || value == self.version_isolation {
                    return;
                }
                self.error = None;
                self.version_isolation = value;
                self.settings_generation = self.settings_generation.wrapping_add(1);
                let generation = self.settings_generation;
                let saving = config_store::store()
                    .update_async(move |config| config.launch.version_isolation = value);
                sender.oneshot_command(async move {
                    SetupCmd::VersionIsolationSaved {
                        generation,
                        result: saving.await.map_err(|err| format!("{err:#}")),
                    }
                });
            }
            SetupMsg::Closed => {
                let _ = sender.output(SetupOut::Closed);
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        root: &Self::Root,
    ) {
        match message {
            SetupCmd::Saved { output, result } => match result {
                Ok(()) => {
                    if self.phase == SetupPhase::Closing {
                        return;
                    }
                    self.phase = SetupPhase::Closing;
                    // 先上报结果再关闭：根组件处理完结果时，关闭动画可能还没结束，
                    // 因此控制器要等 `Closed` 再丢弃。
                    let _ = sender.output(output);
                    // `can-close` 由视图在 update_view 中根据 Closing 阶段放开；延后到本轮
                    // 视图刷新后再关闭，避免被旧的 can-close=false 拒绝。
                    let dialog = root.clone();
                    glib::idle_add_local_once(move || {
                        dialog.close();
                    });
                }
                Err(err) => {
                    self.phase = SetupPhase::Editing;
                    self.error = Some(format!("保存配置失败：{err}"));
                }
            },
            SetupCmd::VersionIsolationSaved { generation, result } => {
                if generation != self.settings_generation {
                    return;
                }
                if let Err(err) = result {
                    self.error = Some(format!("保存配置失败：{err}"));
                }
            }
        }
    }
}

impl SetupWizard {
    /// 从共享配置重新读取完成条件和版本隔离。
    fn reload(&mut self) {
        let (version_isolation, account_ready, finish_hint) = {
            let config = self.config.read();
            (
                config.launch.version_isolation,
                has_default_account(&config),
                finish_block_reason(&config),
            )
        };
        self.version_isolation = version_isolation;
        self.account_ready = account_ready;
        self.finish_hint = finish_hint;
    }

    /// 当前步骤是否可以继续。
    fn can_advance(&self) -> bool {
        match self.step {
            SetupStep::Account => self.account_ready,
            SetupStep::Directory => true,
            SetupStep::Game => self.finish_hint.is_none(),
        }
    }

    /// 点「完成」：完成按钮已经由 `finish_hint` 控制可用状态。
    fn finish(&mut self, sender: &ComponentSender<Self>) {
        if self.finish_hint.is_some() || self.phase != SetupPhase::Editing {
            return;
        }
        self.error = None;
        self.save(sender, SetupOut::Finished);
    }

    /// 先把当前配置落盘，成功后才关闭对话框并上报结果。
    fn save(&mut self, sender: &ComponentSender<Self>, output: SetupOut) {
        self.phase = SetupPhase::Saving;
        let saving = config_store::store().save();
        sender.oneshot_command(async move {
            SetupCmd::Saved {
                output,
                result: saving.await.map_err(|err| format!("{err:#}")),
            }
        });
    }

    /// 「跳过」先确认；确认后同样会保存配置，之后不再弹向导。
    fn confirm_skip(&self, sender: &ComponentSender<Self>) {
        let dialog = adw::AlertDialog::new(
            Some("设置尚未完成，确认跳过？"),
            Some("以后可以在首选项里修改这些设置。"),
        );
        dialog.add_response("continue", "继续设置");
        dialog.add_response("skip", "跳过");
        dialog.set_default_response(Some("continue"));
        dialog.set_close_response("continue");

        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |_, response| {
            if response == "skip" {
                let _ = input.send(SetupMsg::SkipConfirmed);
            }
        });

        if let Some(window) = main_window() {
            dialog.present(Some(&window));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AccountConfig;

    #[test]
    fn finish_requires_a_valid_default_account_and_root() {
        let mut config = Config::default();
        assert!(finish_block_reason(&config).is_some());

        config
            .add_account(
                "player",
                AccountConfig::Offline {
                    username: "Player".to_string(),
                },
            )
            .unwrap();
        assert!(finish_block_reason(&config).is_none());

        config.launch.account = None;
        assert!(finish_block_reason(&config).is_some());

        config.launch.account = Some("missing".to_string());
        assert!(finish_block_reason(&config).is_some());

        config.launch.account = Some("player".to_string());
        config.minecraft_root = "missing-root".to_string();
        assert!(finish_block_reason(&config).is_some());
    }
}
