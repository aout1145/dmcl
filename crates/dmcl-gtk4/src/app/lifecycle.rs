//! 根组件的启动、关闭确认与退出流程。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use super::tasks::TaskMsg;
use super::{AppCmd, AppModel, AppMsg, QuitPhase, background_tasks, config_store};

impl AppModel {
    /// 启动后台补丁处理与自动更新检查。
    pub(super) fn start(&mut self, sender: &ComponentSender<Self>) {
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

    /// 关闭主窗口：直接进入任务退出流程。
    pub(super) fn request_close_main(
        &self,
        _root: &adw::ApplicationWindow,
        _sender: &ComponentSender<Self>,
    ) {
        let _ = self.tasks_center.sender().send(TaskMsg::CloseMain);
    }

    pub(super) fn on_tab_close_requested(
        &self,
        id: u64,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        let Some(page) = self.tabs.get(&id).and_then(|entry| entry.page.clone()) else {
            return;
        };
        let instance_dirty = self
            .instance_tabs
            .values()
            .find(|entry| entry.tab == page)
            .is_some_and(|entry| entry.dirty);
        if instance_dirty {
            let input = sender.input_sender().clone();
            confirm_discard(
                root,
                "放弃未应用的更改？",
                "补丁或加载器更改尚未应用，关闭标签后会丢失。",
                "放弃更改",
                move |discard| {
                    let _ = input.send(AppMsg::TabCloseResult { id, discard });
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
