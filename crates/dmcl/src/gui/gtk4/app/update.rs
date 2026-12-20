//! 启动器更新状态与提示：统一存储更新检查状态，发现新版本时弹窗并打开发布页面。

use std::cell::Cell;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use tokio::sync::watch;

use crate::config::UpdateChannel;
use crate::update::{UpdateCheck, UpdateInfo};

/// 更新检查状态；由启动器统一持有，启动检查和首选项页共用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpdateState {
    /// 正在检查。
    Checking,
    /// 已是最新。
    UpToDate,
    /// 有可用更新。
    Available(UpdateInfo),
    /// 检查失败。
    Failed,
}

/// 更新状态仓库：单次检查在途时忽略重复触发，旧渠道的结果不会覆盖新渠道。
pub(crate) struct UpdateStore {
    state: watch::Sender<UpdateState>,
    generation: Cell<u64>,
    started: Cell<bool>,
    in_flight: Cell<bool>,
}

impl UpdateStore {
    pub fn new() -> Self {
        Self {
            state: watch::channel(UpdateState::Checking).0,
            generation: Cell::new(0),
            started: Cell::new(false),
            in_flight: Cell::new(false),
        }
    }

    pub fn state(&self) -> UpdateState {
        self.state.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<UpdateState> {
        self.state.subscribe()
    }

    /// 还没有开始过检查且当前没有检查在途。
    pub fn needs_check(&self) -> bool {
        !self.started.get() && !self.in_flight.get()
    }

    /// 开始一次检查；已有检查在途时返回 `None`。
    pub fn begin_check(&self) -> Option<u64> {
        if self.in_flight.get() {
            return None;
        }
        self.in_flight.set(true);
        self.started.set(true);
        let generation = self.next_generation();
        self.state
            .send_modify(|state| *state = UpdateState::Checking);
        Some(generation)
    }

    /// 清空状态（例如切换渠道）；在途的旧检查结果会被忽略。
    pub fn reset(&self) {
        self.next_generation();
        self.in_flight.set(false);
        self.started.set(false);
        self.state
            .send_modify(|state| *state = UpdateState::Checking);
    }

    /// 写入检查结果；`generation` 过期时返回 `false` 并丢弃结果。
    pub fn finish(&self, generation: u64, result: &Result<UpdateCheck, String>) -> bool {
        if generation != self.generation.get() {
            return false;
        }
        self.in_flight.set(false);
        let state = match result {
            Ok(UpdateCheck::UpToDate) => UpdateState::UpToDate,
            Ok(UpdateCheck::Available(info)) => UpdateState::Available(info.clone()),
            Err(_) => UpdateState::Failed,
        };
        self.state.send_modify(|current| *current = state);
        true
    }

    fn next_generation(&self) -> u64 {
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        generation
    }
}

/// 弹出发现新版本的提示；确认后打开发布页面。
pub(crate) fn show_dialog(parent: &impl IsA<gtk::Window>, info: &UpdateInfo) {
    let (heading, body) = match info.channel {
        UpdateChannel::Stable => (
            "发现新版本",
            format!(
                "Dacite {} 已发布（当前 {}）。\n可以前往发布页面查看更新说明并下载。",
                info.version,
                env!("DMCL_DISPLAY_VERSION")
            ),
        ),
        UpdateChannel::Nightly => (
            "发现新的 Nightly 构建",
            format!(
                "新的 Nightly 构建 {} 已发布。\n可以前往发布页面查看更新说明并下载。",
                info.version
            ),
        ),
    };
    let dialog = adw::AlertDialog::new(Some(heading), Some(&body));
    dialog.add_response("later", "稍后");
    dialog.add_response("open", "打开发布页面");
    dialog.set_response_appearance("open", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("open"));
    dialog.set_close_response("later");

    let window: gtk::Window = parent.clone().upcast();
    let dialog_window = window.clone();
    let url = info.url.clone();
    dialog.connect_response(None, move |dialog, response| {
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
