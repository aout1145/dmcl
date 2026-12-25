//! 根组件的启动、配置订阅、关闭确认与退出流程。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use super::setup::SetupMsg;
use super::tasks::TaskMsg;
use super::{AppCmd, AppModel, AppMsg, QuitPhase, background_tasks, config_store};
use crate::gui::gtk4::pages::home::HomeMsg;
use crate::gui::gtk4::pages::settings::{InstanceMsg, InstancePage, PreferencesMsg};

impl AppModel {
    /// 启动配置订阅、后台补丁处理与自动更新检查。
    pub(super) fn start(&mut self, sender: &ComponentSender<Self>) {
        let mut changes = config_store::store().changes();
        sender.command(move |out, shutdown| async move {
            loop {
                tokio::select! {
                    changed = changes.changed() => {
                        if changed.is_err() || out.send(AppCmd::ConfigChanged).is_err() {
                            break;
                        }
                    }
                    _ = shutdown.clone().wait() => break,
                }
            }
        });

        let background_config = self.config.clone();
        sender.command(move |_, _| background_tasks::run(background_config));

        if self.first_run {
            return;
        }
        let (auto_check_updates, update_channel) = {
            let config = self.config.read();
            (
                config.launcher.auto_check_updates,
                config.launcher.update_channel,
            )
        };
        if auto_check_updates && let Some(generation) = self.update_store.begin_check() {
            sender.oneshot_command(async move {
                let result = crate::update::check_update(update_channel)
                    .await
                    .map_err(|err| format!("{err:#}"));
                AppCmd::UpdateChecked { generation, result }
            });
        }
    }

    pub(super) fn on_config_changed(&mut self, sender: &ComponentSender<Self>) {
        // roots 只增不减：新 root 补建常驻主页，删掉的保留页面；菜单按配置刷新。
        let roots = self.config.read().minecraft.roots();
        self.sync_roots(roots, sender);
        for home in &self.homes {
            let _ = home.page.controller.sender().send(HomeMsg::ConfigChanged);
        }
        let _ = self
            .preferences
            .controller
            .sender()
            .send(PreferencesMsg::ConfigChanged);
        for entry in self.instance_tabs.values() {
            self.page_host
                .send::<InstancePage>(&entry.tab, InstanceMsg::ConfigChanged);
        }
        if let Some(setup) = &self.setup {
            let _ = setup.sender().send(SetupMsg::ConfigChanged);
        }
    }

    /// 关闭主窗口：有待放弃的「需要确认」内容页时先确认，再进入任务退出流程。
    pub(super) fn request_close_main(
        &self,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        let pending = self.content_tabs.values().any(|entry| entry.pending_dirty);
        if !pending {
            let _ = self.tasks_center.sender().send(TaskMsg::CloseMain);
            return;
        }
        let input = sender.input_sender().clone();
        confirm_discard(
            root,
            "放弃待下载内容？",
            "关闭主窗口会丢失待下载的内容",
            "放弃",
            move |discard| {
                if discard {
                    let _ = input.send(AppMsg::CloseMainConfirmed);
                }
            },
        );
    }

    pub(super) fn on_tab_close_requested(
        &self,
        page: adw::TabPage,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        let instance_dirty = self
            .instance_tabs
            .values()
            .find(|entry| entry.tab == page)
            .is_some_and(|entry| entry.dirty);
        if instance_dirty {
            let input = sender.input_sender().clone();
            let page_for_reply = page;
            confirm_discard(
                root,
                "放弃未应用的更改？",
                "补丁或加载器更改尚未应用，关闭标签后会丢失。",
                "放弃更改",
                move |discard| {
                    let _ = input.send(AppMsg::TabCloseResult {
                        page: page_for_reply.clone(),
                        discard,
                    });
                },
            );
            return;
        }
        let pending_dirty = self
            .content_tabs
            .values()
            .find(|entry| entry.tab == page)
            .is_some_and(|entry| entry.pending_dirty);
        if pending_dirty {
            let input = sender.input_sender().clone();
            let page_for_reply = page;
            confirm_discard(
                root,
                "放弃待下载内容？",
                "关闭页面后会丢失待下载的内容",
                "放弃",
                move |discard| {
                    let _ = input.send(AppMsg::TabCloseResult {
                        page: page_for_reply.clone(),
                        discard,
                    });
                },
            );
            return;
        }
        self.page_host.view.close_page_finish(&page, true);
    }

    /// 保存窗口宽高与最大化状态，写入完成后才销毁窗口。
    pub(super) fn save_window_state_and_quit(
        &mut self,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        if self.quit != QuitPhase::Running {
            return;
        }
        self.quit = QuitPhase::SavingWindowState;
        let (width, height) = root.default_size();
        let maximized = root.is_maximized();
        let saving = config_store::store().update_async(move |config| {
            // 0 表示 GTK 还没确定尺寸（例如窗口从未映射），保留上次的值。
            if width > 0 {
                config.gtk4.window_width = width as u32;
            }
            if height > 0 {
                config.gtk4.window_height = height as u32;
            }
            config.gtk4.window_maximized = maximized;
        });
        sender.oneshot_command(async move {
            AppCmd::WindowStateSaved(saving.await.map_err(|err| format!("{err:#}")))
        });
    }
}

/// 弹出放弃确认框，并把用户是否选择放弃交给回调。
fn confirm_discard(
    window: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    discard_label: &str,
    on_response: impl Fn(bool) + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("cancel", "取消");
    dialog.add_response("discard", discard_label);
    dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |dialog, response| {
        on_response(response == "discard");
        dialog.close();
    });
    dialog.present(Some(window));
}
