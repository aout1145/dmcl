//! 首选项里的「启动器」分类：版本与更新检查、关于入口。

use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::{LauncherConfig, UpdateChannel};
use crate::gui::gtk4::app::update as update_dialog;
use crate::gui::gtk4::app::{ConfigRef, Shell, UpdateState, UpdateStore, config_store};
use crate::update::{OS_MANAGED_UPDATES, UpdateCheck};

const CHANNEL_LABELS: [&str; 2] = ["稳定版", "Nightly"];

fn channel_index(channel: UpdateChannel) -> u32 {
    match channel {
        UpdateChannel::Stable => 0,
        UpdateChannel::Nightly => 1,
    }
}

fn channel_from_index(index: u32) -> UpdateChannel {
    match index {
        1 => UpdateChannel::Nightly,
        _ => UpdateChannel::Stable,
    }
}

fn title_for(state: &UpdateState) -> &'static str {
    match state {
        UpdateState::Checking => "正在检查…",
        UpdateState::UpToDate => "已为最新",
        UpdateState::Available(info) => match info.channel {
            UpdateChannel::Stable => "有更新的版本",
            UpdateChannel::Nightly => "有更新的构建",
        },
        UpdateState::Failed => "无法检查更新",
    }
}

fn subtitle_for(state: &UpdateState) -> String {
    let current = env!("DMCL_DISPLAY_VERSION");
    match state {
        UpdateState::Available(info) => format!("{current} → {}", info.version),
        _ => current.to_string(),
    }
}

fn stack_page_for(state: &UpdateState) -> &'static str {
    if matches!(state, UpdateState::Checking) {
        "checking"
    } else {
        "check"
    }
}

/// 「启动器」分类收到的消息。
#[derive(Debug)]
pub(super) enum LauncherMsg {
    /// 页面显示出来了：还没有检查结果就开始检查。
    Shown,
    /// 共享配置变了：重新读取更新设置。
    ConfigChanged,
    /// 用户选了另一个更新渠道。
    ChannelSelected(u32),
    /// 用户切换了启动时自动检查。
    AutoCheckChanged(bool),
    /// 用户点了刷新按钮。
    Check,
    /// 用户点了「关于 Dacite」。
    About,
}

/// 「启动器」分类的后台命令结果。
#[derive(Debug)]
pub(super) enum LauncherCmd {
    /// 共享更新状态仓库变了。
    StateChanged,
    /// 后台检查结束。
    Checked {
        generation: u64,
        result: Result<UpdateCheck, String>,
    },
}

pub(super) struct LauncherPage {
    config: ConfigRef,
    shell: Rc<Shell>,
    /// 与启动器共用的更新状态。
    store: Rc<UpdateStore>,
    channel: UpdateChannel,
    auto_check: bool,
    state: UpdateState,
}

#[relm4::component(pub(super))]
impl Component for LauncherPage {
    type Init = (Rc<Shell>, Rc<UpdateStore>);
    type Input = LauncherMsg;
    type Output = ();
    type CommandOutput = LauncherCmd;

    view! {
        adw::PreferencesPage {
            adw::PreferencesGroup {
                set_visible: !OS_MANAGED_UPDATES,
                set_title: "更新",
                set_description: Some("检查 Dacite 的新版本并前往发布页面下载。"),

                adw::ActionRow {
                    set_use_markup: false,
                    #[watch]
                    set_title: model.title(),
                    #[watch]
                    set_subtitle: &model.subtitle(),
                    add_suffix = &gtk::Stack {
                        set_valign: gtk::Align::Center,
                        set_hhomogeneous: true,
                        set_vhomogeneous: true,
                        add_named[Some("checking")] = &adw::Spinner {
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,
                        },
                        add_named[Some("check")] = &gtk::Button {
                            set_icon_name: "view-refresh-symbolic",
                            set_tooltip_text: Some("检查更新"),
                            add_css_class: "flat",
                            set_valign: gtk::Align::Center,
                            connect_clicked[sender] => move |_| {
                                sender.input(LauncherMsg::Check);
                            },
                        },
                        #[watch]
                        set_visible_child_name: model.stack_page(),
                    },
                },

                #[name(channel_row)]
                add = &adw::ComboRow {
                    set_title: "更新渠道",
                    set_subtitle: "默认跟随构建类型",
                    set_model: Some(&gtk::StringList::new(&CHANNEL_LABELS)),
                    #[track = "model.channel_index() != channel_row.selected()"]
                    #[block_signal(channel_handler)]
                    set_selected: model.channel_index(),
                    connect_selected_notify[sender] => move |row| {
                        sender.input(LauncherMsg::ChannelSelected(row.selected()));
                    } @channel_handler,
                },

                #[name(auto_check_row)]
                add = &adw::SwitchRow {
                    set_title: "启动时检查更新",
                    set_subtitle: "发现新版本时弹窗提示",
                    #[track = "model.auto_check != auto_check_row.is_active()"]
                    #[block_signal(auto_check_handler)]
                    set_active: model.auto_check,
                    connect_active_notify[sender] => move |row| {
                        sender.input(LauncherMsg::AutoCheckChanged(row.is_active()));
                    } @auto_check_handler,
                },
            },

            adw::PreferencesGroup {
                set_visible: OS_MANAGED_UPDATES,
                set_title: "更新",

                adw::ActionRow {
                    set_use_markup: false,
                    set_title: "更新由操作系统管理",
                    set_subtitle: env!("DMCL_DISPLAY_VERSION"),
                },
            },

            adw::PreferencesGroup {
                adw::ButtonRow {
                    set_title: "关于 Dacite",
                    set_start_icon_name: Some("help-about-symbolic"),
                    connect_activated[sender] => move |_| {
                        sender.input(LauncherMsg::About);
                    },
                },
            },
        }
    }

    fn init(
        (shell, store): Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let config = config_store::store().config();
        let LauncherConfig {
            update_channel: channel,
            auto_check_updates: auto_check,
        } = config.read().launcher.clone();
        let state = store.state();

        // 共享更新状态由启动器统一持有；状态变化通过后台命令回到本组件。
        let mut changes = store.subscribe();
        sender.command(move |out, shutdown| async move {
            let shutdown = shutdown.wait();
            tokio::pin!(shutdown);
            loop {
                tokio::select! {
                    _ = &mut shutdown => break,
                    changed = changes.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        if out.send(LauncherCmd::StateChanged).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let input = sender.input_sender().clone();
        root_widget.connect_map(move |_| {
            let _ = input.send(LauncherMsg::Shown);
        });

        let model = Self {
            config,
            shell,
            store,
            channel,
            auto_check,
            state,
        };
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            LauncherMsg::Shown => {
                self.state = self.store.state();
                if self.store.needs_check() {
                    self.start_check(&sender);
                }
            }
            LauncherMsg::ConfigChanged => self.reload(),
            LauncherMsg::ChannelSelected(index) => {
                let channel = channel_from_index(index);
                if self.channel == channel {
                    return;
                }
                self.channel = channel;
                self.store.reset();
                self.state = self.store.state();
                let shell = Rc::clone(&self.shell);
                config_store::store().update(
                    move |config| config.launcher.update_channel = channel,
                    move |err| shell.global_toast(&format!("无法保存更新设置：{err:#}")),
                );
                self.start_check(&sender);
            }
            LauncherMsg::AutoCheckChanged(active) => {
                if self.auto_check == active {
                    return;
                }
                self.auto_check = active;
                let shell = Rc::clone(&self.shell);
                config_store::store().update(
                    move |config| config.launcher.auto_check_updates = active,
                    move |err| shell.global_toast(&format!("无法保存更新设置：{err:#}")),
                );
            }
            LauncherMsg::Check => self.start_check(&sender),
            LauncherMsg::About => {
                if let Some(window) = relm4::main_adw_application().active_window() {
                    crate::gui::gtk4::app::show_about(&window);
                }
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
            LauncherCmd::StateChanged => {
                self.state = self.store.state();
            }
            LauncherCmd::Checked { generation, result } => {
                let applied = self.store.finish(generation, &result);
                self.state = self.store.state();
                if applied
                    && let Ok(UpdateCheck::Available(info)) = result
                    && let Some(window) = relm4::main_adw_application().active_window()
                {
                    update_dialog::show_dialog(&window, &self.shell, &info, false);
                }
            }
        }
    }
}

impl LauncherPage {
    fn title(&self) -> &'static str {
        title_for(&self.state)
    }

    fn subtitle(&self) -> String {
        subtitle_for(&self.state)
    }

    fn stack_page(&self) -> &'static str {
        stack_page_for(&self.state)
    }

    fn channel_index(&self) -> u32 {
        channel_index(self.channel)
    }

    fn start_check(&mut self, sender: &ComponentSender<LauncherPage>) {
        let Some(generation) = self.store.begin_check() else {
            return;
        };
        self.state = UpdateState::Checking;
        let channel = self.channel;
        sender.oneshot_command(async move {
            let result = crate::update::check_update(channel)
                .await
                .map_err(|err| format!("{err:#}"));
            LauncherCmd::Checked { generation, result }
        });
    }

    fn reload(&mut self) {
        let (channel, auto_check) = {
            let config = self.config.read();
            (
                config.launcher.update_channel,
                config.launcher.auto_check_updates,
            )
        };

        if self.channel != channel {
            self.channel = channel;
            self.store.reset();
            self.state = self.store.state();
        }
        self.auto_check = auto_check;
    }
}

#[cfg(test)]
mod tests {
    use crate::update::UpdateInfo;

    use super::*;

    #[test]
    fn channel_index_round_trips() {
        for channel in [UpdateChannel::Stable, UpdateChannel::Nightly] {
            assert_eq!(channel_from_index(channel_index(channel)), channel);
        }
        assert_eq!(channel_from_index(99), UpdateChannel::Stable);
    }

    #[test]
    fn available_state_shows_target_version_and_channel_specific_title() {
        let available = UpdateState::Available(UpdateInfo {
            channel: UpdateChannel::Nightly,
            version: "0.2.0-nightly+2000".to_string(),
            url: "https://example.com".to_string(),
        });
        assert_eq!(title_for(&available), "有更新的构建");
        assert_eq!(
            subtitle_for(&available),
            format!("{} → 0.2.0-nightly+2000", env!("DMCL_DISPLAY_VERSION"))
        );
        assert_eq!(stack_page_for(&available), "check");
        assert_eq!(title_for(&UpdateState::UpToDate), "已为最新");
        assert_eq!(title_for(&UpdateState::Failed), "无法检查更新");
    }

    #[test]
    fn checking_state_shows_spinner_page() {
        assert_eq!(stack_page_for(&UpdateState::Checking), "checking");
        assert_eq!(title_for(&UpdateState::Checking), "正在检查…");
    }
}
