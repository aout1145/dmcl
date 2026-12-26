//! 启动器更新状态与提示：统一存储更新检查状态，发现新版本时弹窗并打开发布页面。

use std::cell::Cell;
use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::{Sender, SharedState};

use super::config_store;
use super::shell::Shell;
use crate::config::UpdateChannel;
use crate::update::{OS_MANAGED_UPDATES, UpdateCheck, UpdateInfo};

/// 更新检查状态；由启动器统一持有，启动检查和首选项页共用。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum UpdateState {
    /// 正在检查。
    #[default]
    Checking,
    /// 已是最新。
    UpToDate,
    /// 有可用更新。
    Available(UpdateInfo),
    /// 检查失败。
    Failed,
}

/// 更新检查的生命周期；互斥状态集中在一个枚举里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckPhase {
    /// 还没有检查过，或切换渠道后清空。
    Idle,
    /// 一次检查在途。
    InFlight,
    /// 已有结果，等待显式重新检查或切换渠道。
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CheckState {
    phase: CheckPhase,
    generation: u64,
}

/// 更新状态仓库：单次检查在途时忽略重复触发，旧渠道的结果不会覆盖新渠道。
pub(crate) struct UpdateStore {
    state: SharedState<UpdateState>,
    check: Cell<CheckState>,
}

impl UpdateStore {
    pub fn new() -> Self {
        Self {
            state: SharedState::new(),
            check: Cell::new(CheckState {
                phase: CheckPhase::Idle,
                generation: 0,
            }),
        }
    }

    pub fn state(&self) -> UpdateState {
        self.state.read().clone()
    }

    fn set_state(&self, state: UpdateState) {
        *self.state.write() = state;
    }

    /// 状态每次修改后向 `sender` 发送 `f(&UpdateState)` 生成的消息。
    pub fn subscribe<Msg>(
        &self,
        sender: &Sender<Msg>,
        f: impl Fn(&UpdateState) -> Msg + Send + Sync + 'static,
    ) where
        Msg: Send + 'static,
    {
        self.state.subscribe(sender, f);
    }

    /// 还没有开始过检查且当前没有检查在途。
    pub fn needs_check(&self) -> bool {
        self.check.get().phase == CheckPhase::Idle
    }

    /// 开始一次检查；已有检查在途或构建由操作系统管理更新时返回 `None`。
    pub fn begin_check(&self) -> Option<u64> {
        let state = self.check.get();
        if OS_MANAGED_UPDATES || state.phase == CheckPhase::InFlight {
            return None;
        }
        let generation = state.generation.wrapping_add(1);
        self.check.set(CheckState {
            phase: CheckPhase::InFlight,
            generation,
        });
        self.set_state(UpdateState::Checking);
        Some(generation)
    }

    /// 清空状态（例如切换渠道）；在途的旧检查结果会被忽略。
    pub fn reset(&self) {
        let state = self.check.get();
        self.check.set(CheckState {
            phase: CheckPhase::Idle,
            generation: state.generation.wrapping_add(1),
        });
        self.set_state(UpdateState::Checking);
    }

    /// 写入检查结果；`generation` 过期时返回 `false` 并丢弃结果。
    pub fn finish(&self, generation: u64, result: &Result<UpdateCheck, String>) -> bool {
        let check = self.check.get();
        if check.phase != CheckPhase::InFlight || generation != check.generation {
            return false;
        }
        self.check.set(CheckState {
            phase: CheckPhase::Done,
            generation,
        });
        let state = match result {
            Ok(UpdateCheck::UpToDate) => UpdateState::UpToDate,
            Ok(UpdateCheck::Available(info)) => UpdateState::Available(info.clone()),
            Err(_) => UpdateState::Failed,
        };
        self.set_state(state);
        true
    }
}

/// 弹出发现新版本的提示；确认后打开发布页面。
///
/// `allow_disable` 仅在启动时自动检查时开启：弹窗内显示「启动时不再提示」复选框，
/// 勾选后无论是确认、稍后还是关闭弹窗都会关闭 `launcher.auto_check_updates`；
/// 手动检查不显示该复选框。
pub(crate) fn show_dialog(
    parent: &impl IsA<gtk::Window>,
    shell: &Rc<Shell>,
    info: &UpdateInfo,
    allow_disable: bool,
) {
    let heading = match info.channel {
        UpdateChannel::Stable => "发现新版本",
        UpdateChannel::Nightly => "发现新的 Nightly 构建",
    };
    let body = format!("新版本：{}", info.version);
    let dialog = adw::AlertDialog::new(Some(heading), Some(&body));
    dialog.set_body_use_markup(false);
    // 默认在中窄宽度下会把响应按钮纵向堆叠；更新提示只有两个按钮，保持横向更紧凑。
    dialog.set_prefer_wide_layout(true);
    let disable_check = allow_disable.then(|| {
        let check = gtk::CheckButton::with_label("启动时不再提示");
        check.set_halign(gtk::Align::Center);
        dialog.set_extra_child(Some(&check));
        check
    });
    dialog.add_response("later", "稍后");
    dialog.add_response("open", "打开发布页面");
    dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("open"));
    dialog.set_close_response("later");

    let window: gtk::Window = parent.clone().upcast();
    let dialog_window = window.clone();
    let url = info.url.clone();
    let shell = Rc::clone(shell);
    dialog.connect_response(None, move |dialog, response| {
        if let Some(check) = &disable_check
            && check.is_active()
        {
            let shell = Rc::clone(&shell);
            config_store::store().update(
                |config| config.launcher.auto_check_updates = false,
                move |err| shell.global_toast(&format!("无法保存更新设置：{err:#}")),
            );
        }
        if response == "open" {
            open_uri(&dialog_window, &url);
        }
        dialog.close();
    });
    dialog.present(Some(&window));
}

/// 在默认浏览器中打开链接。
pub(crate) fn open_uri(parent: &impl IsA<gtk::Window>, uri: &str) {
    let launcher = gtk::UriLauncher::new(uri);
    let uri = uri.to_string();
    launcher.launch(
        Some(parent),
        None::<&gtk::gio::Cancellable>,
        move |result| {
            if let Err(err) = result {
                eprintln!("无法打开链接 {uri}：{err}");
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribers_receive_update_state_changes() {
        let store = UpdateStore::new();
        let (sender, receiver) = relm4::channel();
        store.subscribe(&sender, |state| state.clone());

        let generation = store.begin_check().unwrap();
        assert_eq!(receiver.recv_sync(), Some(UpdateState::Checking));
        assert!(store.finish(generation, &Ok(UpdateCheck::UpToDate)));
        assert_eq!(receiver.recv_sync(), Some(UpdateState::UpToDate));
    }

    fn available() -> UpdateInfo {
        UpdateInfo {
            channel: UpdateChannel::Stable,
            version: "0.2.0".to_string(),
            url: "https://example.com".to_string(),
        }
    }

    #[test]
    fn a_running_check_cannot_be_started_twice() {
        let store = UpdateStore::new();
        assert!(store.needs_check());
        let first = store.begin_check().expect("第一次应当开始");
        assert!(!store.needs_check());
        assert!(store.begin_check().is_none());
        assert_eq!(store.state(), UpdateState::Checking);
        assert!(store.finish(first, &Ok(UpdateCheck::UpToDate)));
        assert_eq!(store.state(), UpdateState::UpToDate);
        assert!(!store.needs_check());
    }

    #[test]
    fn stale_results_after_a_reset_are_ignored() {
        let store = UpdateStore::new();
        let old = store.begin_check().unwrap();
        store.reset();
        assert!(store.needs_check());
        let new = store.begin_check().unwrap();
        assert!(!store.finish(old, &Ok(UpdateCheck::Available(available()))));
        assert_eq!(store.state(), UpdateState::Checking);
        assert!(store.finish(new, &Ok(UpdateCheck::UpToDate)));
        assert_eq!(store.state(), UpdateState::UpToDate);
    }

    #[test]
    fn errors_enter_the_failed_state() {
        let store = UpdateStore::new();
        let generation = store.begin_check().unwrap();
        assert!(store.finish(generation, &Err("失败".to_string())));
        assert_eq!(store.state(), UpdateState::Failed);
    }
}
