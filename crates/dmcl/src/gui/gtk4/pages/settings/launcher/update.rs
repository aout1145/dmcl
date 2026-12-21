//! 首选项里的「启动器」分类：版本与更新检查、关于入口。

use std::cell::Cell;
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

/// 「启动器」分类收到的消息。
#[derive(Debug)]
pub(super) enum UpdateMsg {
    /// 页面显示出来了：还没有检查结果就开始检查。
    Shown,
    /// 共享配置变了：重新读取更新设置。
    ConfigChanged,
    /// 更新状态变了：从共享仓库同步。
    StateChanged,
    /// 用户选了另一个更新渠道。
    ChannelSelected(u32),
    /// 用户切换了启动时自动检查。
    AutoCheckChanged(bool),
    /// 用户点了刷新按钮。
    Check,
    /// 后台检查结束。
    Checked {
        applied: bool,
        result: Result<UpdateCheck, String>,
    },
    /// 用户点了「关于 Dacite」。
    About,
}

pub(super) struct UpdatePage {
    config: ConfigRef,
    shell: Rc<Shell>,
    /// 同步控件时临时屏蔽信号。
    syncing: Rc<Cell<bool>>,
    /// 与启动器共用的更新状态。
    store: Rc<UpdateStore>,
    channel: UpdateChannel,
    auto_check: bool,
    state: UpdateState,
    channel_row: adw::ComboRow,
    auto_check_row: adw::SwitchRow,
}

#[relm4::component(pub(super))]
impl SimpleComponent for UpdatePage {
    type Init = (Rc<Shell>, Rc<UpdateStore>);
    type Input = UpdateMsg;
    type Output = ();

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
                                sender.input(UpdateMsg::Check);
                            },
                        },
                        #[watch]
                        set_visible_child_name: if matches!(model.state, UpdateState::Checking) {
                            "checking"
                        } else {
                            "check"
                        },
                    },
                },

                #[local_ref]
                channel_row -> adw::ComboRow {},

                #[local_ref]
                auto_check_row -> adw::SwitchRow {},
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
                        sender.input(UpdateMsg::About);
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
        let syncing = Rc::new(Cell::new(false));
        let state = store.state();

        let mut changes = store.subscribe();
        let change_sender = sender.clone();
        relm4::spawn_local(async move {
            while changes.changed().await.is_ok() {
                if change_sender
                    .input_sender()
                    .send(UpdateMsg::StateChanged)
                    .is_err()
                {
                    break;
                }
            }
        });
        root_widget.connect_map({
            let sender = sender.clone();
            move |_| {
                let _ = sender.input_sender().send(UpdateMsg::Shown);
            }
        });

        let channel_row = adw::ComboRow::builder()
            .title("更新渠道")
            .subtitle("默认跟随构建类型")
            .model(&gtk::StringList::new(&CHANNEL_LABELS))
            .selected(channel_index(channel))
            .build();
        connect_combo(&channel_row, &syncing, &sender);

        let auto_check_row = adw::SwitchRow::builder()
            .title("启动时检查更新")
            .subtitle("发现新版本时弹窗提示")
            .active(auto_check)
            .build();
        connect_switch(&auto_check_row, &syncing, &sender);

        let model = UpdatePage {
            config,
            shell,
            syncing,
            store,
            channel,
            auto_check,
            state,
            channel_row: channel_row.clone(),
            auto_check_row: auto_check_row.clone(),
        };
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            UpdateMsg::Shown => {
                self.sync_state();
                if self.store.needs_check() {
                    self.start_check(&sender);
                }
            }
            UpdateMsg::ConfigChanged => self.reload(),
            UpdateMsg::StateChanged => self.sync_state(),
            UpdateMsg::ChannelSelected(index) => {
                let channel = channel_from_index(index);
                if self.channel == channel {
                    return;
                }
                self.channel = channel;
                self.store.reset();
                self.sync_state();
                let shell = self.shell.clone();
                config_store::store().update(
                    move |config| config.launcher.update_channel = channel,
                    move |err| shell.global_toast(&format!("无法保存更新设置：{err:#}")),
                );
                self.start_check(&sender);
            }
            UpdateMsg::AutoCheckChanged(active) => {
                if self.auto_check == active {
                    return;
                }
                self.auto_check = active;
                let shell = self.shell.clone();
                config_store::store().update(
                    move |config| config.launcher.auto_check_updates = active,
                    move |err| shell.global_toast(&format!("无法保存更新设置：{err:#}")),
                );
            }
            UpdateMsg::Check => self.start_check(&sender),
            UpdateMsg::Checked { applied, result } => {
                if applied
                    && let Ok(UpdateCheck::Available(info)) = result
                    && let Some(window) = relm4::main_adw_application().active_window()
                {
                    update_dialog::show_dialog(&window, &self.shell, &info, false);
                }
            }
            UpdateMsg::About => {
                if let Some(window) = relm4::main_adw_application().active_window() {
                    crate::gui::gtk4::app::show_about(&window);
                }
            }
        }
    }
}

impl UpdatePage {
    fn start_check(&mut self, sender: &ComponentSender<UpdatePage>) {
        let Some(generation) = self.store.begin_check() else {
            return;
        };
        self.state = UpdateState::Checking;
        let channel = self.channel;
        let store = Rc::clone(&self.store);
        let input = sender.input_sender().clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        relm4::spawn(async move {
            let result = crate::update::check_update(channel)
                .await
                .map_err(|err| format!("{err:#}"));
            let _ = tx.send(result);
        });
        relm4::spawn_local(async move {
            if let Ok(result) = rx.await {
                let applied = store.finish(generation, &result);
                let _ = input.send(UpdateMsg::Checked { applied, result });
            }
        });
    }

    fn sync_state(&mut self) {
        self.state = self.store.state();
    }

    fn reload(&mut self) {
        let config = self.config.read();
        let channel = config.launcher.update_channel;
        let auto_check = config.launcher.auto_check_updates;
        drop(config);

        if self.channel != channel {
            self.channel = channel;
            self.store.reset();
            self.sync_state();
            self.syncing.set(true);
            self.channel_row.set_selected(channel_index(channel));
            self.syncing.set(false);
        }
        if self.auto_check != auto_check {
            self.auto_check = auto_check;
            self.syncing.set(true);
            self.auto_check_row.set_active(auto_check);
            self.syncing.set(false);
        }
    }

    fn title(&self) -> &'static str {
        match &self.state {
            UpdateState::Checking => "正在检查…",
            UpdateState::UpToDate => "已为最新",
            UpdateState::Available(info) => match info.channel {
                UpdateChannel::Stable => "有更新的版本",
                UpdateChannel::Nightly => "有更新的构建",
            },
            UpdateState::Failed => "无法检查更新",
        }
    }

    fn subtitle(&self) -> String {
        let current = env!("DMCL_DISPLAY_VERSION");
        match &self.state {
            UpdateState::Available(info) => format!("{current} → {}", info.version),
            _ => current.to_string(),
        }
    }
}

fn connect_combo(
    row: &adw::ComboRow,
    syncing: &Rc<Cell<bool>>,
    sender: &ComponentSender<UpdatePage>,
) {
    let syncing = Rc::clone(syncing);
    let sender = sender.clone();
    row.connect_selected_notify(move |row| {
        if syncing.get() {
            return;
        }
        let _ = sender
            .input_sender()
            .send(UpdateMsg::ChannelSelected(row.selected()));
    });
}

fn connect_switch(
    row: &adw::SwitchRow,
    syncing: &Rc<Cell<bool>>,
    sender: &ComponentSender<UpdatePage>,
) {
    let syncing = Rc::clone(syncing);
    let sender = sender.clone();
    row.connect_active_notify(move |row| {
        if syncing.get() {
            return;
        }
        let _ = sender
            .input_sender()
            .send(UpdateMsg::AutoCheckChanged(row.is_active()));
    });
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_index_round_trips() {
        for channel in [UpdateChannel::Stable, UpdateChannel::Nightly] {
            assert_eq!(channel_from_index(channel_index(channel)), channel);
        }
    }
}
